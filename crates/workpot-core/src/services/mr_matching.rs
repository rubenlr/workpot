//! Finds where the branch of an MR is checked out. Reads only the database, not git.

use crate::domain::merge_request::{MergeRequestInfo, ProjectRef};
use crate::domain::{BRANCH_UNBORN, normalize_remote_url};
use crate::error::Result;
use rusqlite::{Connection, params};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

/// Every fork has these, so the name alone says nothing about where a branch is from.
const DEFAULT_BRANCHES: [&str; 4] = ["main", "master", "develop", "trunk"];

/// Hosts that take SSH on the port of HTTPS, under another name.
const SSH_ALIASES: [(&str, &str); 2] = [
    ("ssh.github.com", "github.com"),
    ("altssh.gitlab.com", "gitlab.com"),
];

/// Length of the commit that the catalog has instead of a branch for a detached HEAD.
const SHORT_COMMIT: usize = 7;

/// A main checkout or a linked worktree. The folder of a bare repo is none.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Checkout {
    pub path: PathBuf,
    /// As [`RepoRecord::git_common_dir`](crate::RepoRecord), which tells to which repo of the
    /// catalog a worktree belongs that is not in there itself.
    pub git_common_dir: PathBuf,
}

/// A project on a host, however its URL is written: SSH or HTTPS, with or without a port. Hosts do
/// not tell the case of paths apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ProjectName {
    host: String,
    path: String,
}

impl ProjectName {
    /// `None` when `normalized` is no address on a host, such as a folder.
    fn from_normalized(normalized: &str) -> Option<Self> {
        let (authority, path) = normalized.split_once('/')?;
        let host = match authority.rsplit_once(':') {
            Some((host, port)) if is_port(port) => host,
            Some(_) => return None,
            None => authority,
        };
        let path = path.trim_matches('/');
        if host.is_empty() || host.starts_with('.') || host.contains('@') || path.is_empty() {
            return None;
        }
        let host = host.to_ascii_lowercase();
        let alias = SSH_ALIASES.iter().find(|(alias, _)| *alias == host);
        Some(Self {
            host: alias.map_or(host, |(_, name)| (*name).to_string()),
            path: path.to_lowercase(),
        })
    }

    /// A host can have its projects in a folder of its website, which SSH URLs do not have. So
    /// there can be two names.
    fn all_of(project: &ProjectRef, host: &str) -> Vec<Self> {
        let of_website = project.web_url.as_deref().and_then(normalize_remote_url);
        [Some(format!("{host}/{}", project.path)), of_website]
            .into_iter()
            .flatten()
            .filter_map(|normalized| Self::from_normalized(&normalized))
            .collect()
    }
}

fn is_port(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// Host names in the remotes of all projects.
pub(crate) fn remote_hosts(conn: &Connection) -> Result<BTreeSet<String>> {
    let remotes = remote_names(conn)?;
    Ok(remotes.into_iter().map(|(name, _)| name.host).collect())
}

/// The remotes that are on a host, each with the id of its project.
fn remote_names(conn: &Connection) -> Result<Vec<(ProjectName, String)>> {
    let mut statement = conn.prepare_cached(
        "SELECT url_normalized, project_id FROM project_remotes
         UNION SELECT root_remote_normalized, id FROM projects",
    )?;
    let mut rows = statement.query([])?;
    let mut names = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(name) = ProjectName::from_normalized(&row.get::<_, String>(0)?) {
            names.push((name, row.get(1)?));
        }
    }
    Ok(names)
}

/// Where the HEAD of a checkout is.
struct Head {
    checkout: Checkout,
    /// `None` when it is on no branch.
    branch: Option<String>,
    /// Can be shortened, see [`SHORT_COMMIT`].
    commit: Option<String>,
}

impl Head {
    fn new(checkout: Checkout, branch: Option<String>, commit: Option<String>) -> Self {
        let is_commit = |name: &str| {
            name.len() == SHORT_COMMIT
                && name.bytes().all(|byte| byte.is_ascii_hexdigit())
                && commit
                    .as_ref()
                    .is_none_or(|commit| commit.starts_with(name))
        };
        let (branch, commit) = match branch {
            Some(name) if is_commit(&name) => (None, commit.or(Some(name))),
            Some(name) if name == BRANCH_UNBORN && commit.is_none() => (None, None),
            branch => (branch, commit),
        };
        Self {
            checkout,
            branch,
            commit,
        }
    }

    fn is_at(&self, commit: Option<&str>) -> bool {
        match (&self.commit, commit) {
            (Some(own), Some(commit)) => own.len() >= SHORT_COMMIT && commit.starts_with(own),
            _ => false,
        }
    }

    fn is_on(&self, branch: Option<&str>) -> bool {
        branch.is_some() && self.branch.as_deref() == branch
    }
}

fn is_default_branch(name: &str) -> bool {
    DEFAULT_BRANCHES.contains(&name)
}

/// A remote-tracking branch with the name of an MR's branch.
struct RemoteBranch {
    git_common_dir: PathBuf,
    project: Option<String>,
    tip: Option<String>,
}

struct Catalog {
    heads: Vec<Head>,
    heads_by_branch: HashMap<String, Vec<usize>>,
    /// Ids of the projects that have a remote.
    projects: HashMap<ProjectName, HashSet<String>>,
    projects_by_repo: HashMap<PathBuf, HashSet<String>>,
    remote_branches: HashMap<String, Vec<RemoteBranch>>,
}

/// The checkouts of each MR, in the same order. Those at its head commit come first.
pub(crate) fn checkouts(
    conn: &Connection,
    merge_requests: &[&MergeRequestInfo],
) -> Result<Vec<Vec<Checkout>>> {
    if merge_requests.is_empty() {
        return Ok(Vec::new());
    }
    let catalog = Catalog::load(conn, merge_requests)?;
    Ok(merge_requests
        .iter()
        .map(|merge_request| catalog.checkouts(merge_request))
        .collect())
}

impl Catalog {
    fn load(conn: &Connection, merge_requests: &[&MergeRequestInfo]) -> Result<Self> {
        let heads = heads(conn)?;
        let mut heads_by_branch: HashMap<String, Vec<usize>> = HashMap::new();
        for (index, head) in heads.iter().enumerate() {
            if let Some(branch) = &head.branch {
                heads_by_branch
                    .entry(branch.clone())
                    .or_default()
                    .push(index);
            }
        }
        let mut projects: HashMap<ProjectName, HashSet<String>> = HashMap::new();
        for (name, id) in remote_names(conn)? {
            projects.entry(name).or_default().insert(id);
        }
        let checked_out = heads.iter().filter_map(|head| head.branch.as_deref());
        let branches: BTreeSet<&str> = merge_requests
            .iter()
            .map(|merge_request| merge_request.source_branch.as_str())
            .chain(checked_out.filter(|name| !is_default_branch(name)))
            .collect();
        let remote_branches = remote_branches(conn, &branches)?;
        Ok(Self {
            heads,
            heads_by_branch,
            projects,
            projects_by_repo: projects_by_repo(conn)?,
            remote_branches,
        })
    }

    fn checkouts(&self, merge_request: &MergeRequestInfo) -> Vec<Checkout> {
        let commit = merge_request.head_commit.as_deref();
        let source = Source::new(self, merge_request);
        let mut found: Vec<&Head> = self
            .on_branch(&merge_request.source_branch)
            .filter(|head| {
                self.is_in(head, &source.projects)
                    && !self.can_be_of_target(head, merge_request, &source)
            })
            .collect();
        if source.is_other_project {
            found.extend(self.at_commit_of_unknown_fork(merge_request, &source));
        }
        if found.is_empty() && source.projects.is_empty() {
            found.extend(self.with_same_branch_and_commit(merge_request, &source));
        }
        found.sort_by_key(|head| (!head.is_at(commit), &head.checkout));
        found.dedup_by_key(|head| &head.checkout);
        found
            .into_iter()
            .map(|head| head.checkout.clone())
            .collect()
    }

    fn on_branch(&self, name: &str) -> impl Iterator<Item = &Head> {
        let indexes = self.heads_by_branch.get(name);
        indexes
            .into_iter()
            .flatten()
            .map(|index| &self.heads[*index])
    }

    fn is_in(&self, head: &Head, projects: &HashSet<String>) -> bool {
        self.projects_by_repo
            .get(&head.checkout.git_common_dir)
            .is_some_and(|own| !own.is_disjoint(projects))
    }

    /// Whether `head`, on the branch of an MR from a fork, can be on the branch of that name in the
    /// target project.
    ///
    /// The catalog does not know which remote of a clone has which URL. So when any clone has
    /// fetched a branch of that name, the commit has to decide. This is not asked for an MR without
    /// a fork, because a project often has mirrors, or remotes that nobody uses.
    fn can_be_of_target(
        &self,
        head: &Head,
        merge_request: &MergeRequestInfo,
        source: &Source,
    ) -> bool {
        if !source.is_other_project || !self.is_in(head, &source.target_projects) {
            return false;
        }
        let name = merge_request.source_branch.as_str();
        // After the merge, the target branch can have the same commit.
        if head.is_on(merge_request.target_branch.as_deref()) {
            return true;
        }
        let commit = merge_request.head_commit.as_deref();
        if head.is_at(commit) {
            return false;
        }
        is_default_branch(name)
            || (self.is_fetched_in_any(name, &source.projects)
                && !self.was_fetched_here(head, name, commit))
    }

    fn is_fetched_in_any(&self, name: &str, projects: &HashSet<String>) -> bool {
        self.remote_branches_named(name).any(|branch| {
            let project = branch.project.as_ref();
            project.is_some_and(|project| projects.contains(project))
        })
    }

    /// Whether the clone of `head` has a remote-tracking branch with this name and commit.
    fn was_fetched_here(&self, head: &Head, name: &str, commit: Option<&str>) -> bool {
        self.remote_branches_named(name).any(|branch| {
            branch.git_common_dir == head.checkout.git_common_dir
                && branch.tip.is_some()
                && branch.tip.as_deref() == commit
        })
    }

    fn has_remote_branch(&self, head: &Head) -> bool {
        let name = head.branch.as_deref().unwrap_or_default();
        self.remote_branches_named(name)
            .any(|branch| branch.git_common_dir == head.checkout.git_common_dir)
    }

    fn remote_branches_named(&self, name: &str) -> impl Iterator<Item = &RemoteBranch> {
        self.remote_branches.get(name).into_iter().flatten()
    }

    /// Whoever looks at an MR from a fork often has no remote for it, and the branch any name. But
    /// branches of the target project have the same commit once the MR is merged.
    fn at_commit_of_unknown_fork<'a>(
        &'a self,
        merge_request: &'a MergeRequestInfo,
        source: &Source,
    ) -> impl Iterator<Item = &'a Head> {
        let projects: HashSet<String> = source
            .target_projects
            .difference(&source.projects)
            .cloned()
            .collect();
        self.heads.iter().filter(move |head| {
            let is_long_lived = head.branch.as_deref().is_some_and(is_default_branch)
                || head.is_on(merge_request.target_branch.as_deref());
            head.is_at(merge_request.head_commit.as_deref())
                && !is_long_lived
                && self.is_in(head, &projects)
                && !self.has_remote_branch(head)
        })
    }

    /// No remote has the URL of the project: it was renamed or moved, or the remote goes by a name
    /// from the configuration of SSH. The commit makes sure that the branch is the right one.
    fn with_same_branch_and_commit(
        &self,
        merge_request: &MergeRequestInfo,
        source: &Source,
    ) -> impl Iterator<Item = &Head> {
        let name = merge_request.source_branch.as_str();
        let commit = merge_request.head_commit.as_deref();
        self.on_branch(name).filter(move |head| {
            // Those of the target project were looked at as an unknown fork.
            let is_of_target = source.is_other_project && self.is_in(head, &source.target_projects);
            !is_default_branch(name)
                && !is_of_target
                && !head.is_on(merge_request.target_branch.as_deref())
                && (head.is_at(commit) || self.was_fetched_here(head, name, commit))
        })
    }
}

/// Where the branch of an MR is from, and which projects of the catalog that is.
struct Source {
    projects: HashSet<String>,
    target_projects: HashSet<String>,
    /// A fork, or not known because it was deleted or is hidden.
    is_other_project: bool,
}

impl Source {
    fn new(catalog: &Catalog, merge_request: &MergeRequestInfo) -> Self {
        let projects_of = |project: &ProjectRef| -> HashSet<String> {
            ProjectName::all_of(project, &merge_request.host.host)
                .iter()
                .filter_map(|name| catalog.projects.get(name))
                .flatten()
                .cloned()
                .collect()
        };
        let source = merge_request.source_project.as_ref();
        let target = &merge_request.target_project;
        Self {
            projects: source.map(projects_of).unwrap_or_default(),
            target_projects: projects_of(target),
            is_other_project: source.is_none_or(|source| source.path != target.path),
        }
    }
}

/// A repo and its linked worktree can both be in the catalog. They share the git directory, but a
/// row of `worktrees` belongs to only one of them. `git_common_dir` is empty in old rows.
fn heads(conn: &Connection) -> Result<Vec<Head>> {
    let mut statement = conn.prepare_cached(
        "SELECT tree.path, COALESCE(NULLIF(owner.git_common_dir, ''), owner.path),
                COALESCE(itself.branch, tree.head_branch),
                CASE WHEN itself.branch IS NULL THEN tip.tip_oid ELSE itself.head_commit END
         FROM worktrees AS tree
         JOIN locations AS owner ON owner.path = tree.location_path
         LEFT JOIN locations AS itself ON itself.path = tree.path
         LEFT JOIN branches AS tip ON tip.location_path = tree.location_path
           AND tip.kind = 'local' AND tip.name = tree.head_branch AND tip.remote_name = ''
         UNION ALL
         SELECT path, COALESCE(NULLIF(git_common_dir, ''), path), branch, head_commit
         FROM locations
         -- Not known for a bare repo.
         WHERE is_dirty IS NOT NULL AND path NOT IN (SELECT path FROM worktrees)",
    )?;
    let rows = statement.query_map([], |row| {
        let checkout = Checkout {
            path: PathBuf::from(row.get::<_, String>(0)?),
            git_common_dir: PathBuf::from(row.get::<_, String>(1)?),
        };
        Ok(Head::new(checkout, row.get(2)?, row.get(3)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn projects_by_repo(conn: &Connection) -> Result<HashMap<PathBuf, HashSet<String>>> {
    let mut statement = conn.prepare_cached(
        "SELECT COALESCE(NULLIF(git_common_dir, ''), path), project_id FROM locations
         WHERE project_id IS NOT NULL",
    )?;
    let mut rows = statement.query([])?;
    let mut projects: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let repo = PathBuf::from(row.get::<_, String>(0)?);
        projects.entry(repo).or_default().insert(row.get(1)?);
    }
    Ok(projects)
}

/// The remote-tracking branches with one of `names`, by name.
fn remote_branches(
    conn: &Connection,
    names: &BTreeSet<&str>,
) -> Result<HashMap<String, Vec<RemoteBranch>>> {
    let mut statement = conn.prepare_cached(
        "SELECT branch.name, COALESCE(NULLIF(repo.git_common_dir, ''), repo.path),
                repo.project_id, branch.tip_oid
         FROM json_each(?1) AS wanted
         CROSS JOIN branches AS branch ON branch.name = wanted.value AND branch.kind = 'remote'
         JOIN locations AS repo ON repo.path = branch.location_path",
    )?;
    let names = Value::from_iter(names.iter().copied());
    let mut rows = statement.query(params![names.to_string()])?;
    let mut branches: HashMap<String, Vec<RemoteBranch>> = HashMap::new();
    while let Some(row) = rows.next()? {
        branches.entry(row.get(0)?).or_default().push(RemoteBranch {
            git_common_dir: PathBuf::from(row.get::<_, String>(1)?),
            project: row.get(2)?,
            tip: row.get(3)?,
        });
    }
    Ok(branches)
}
