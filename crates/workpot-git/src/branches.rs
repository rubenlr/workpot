//! The branches of a repository: where work lands, which names are protected, which upstream is a
//! branch's own, and which commits have not landed.

use crate::repo::Repo;
use crate::{Error, Oid, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};

/// Protected and, on a remote, a target, in every repository.
const BUILT_IN: [&str; 3] = ["main", "master", "release/*"];

/// Where git keeps local branches.
pub(crate) const HEADS: &str = "refs/heads/";
/// Where git keeps remote-tracking branches.
pub(crate) const REMOTES: &str = "refs/remotes/";

const TARGET_KEY: &str = "workpot-git.target";
const PROTECTED_KEY: &str = "workpot-git.protected";

#[derive(Debug, Clone)]
pub struct LocalBranch {
    pub name: String,
    pub tip: Oid,
    /// What the branch is set to follow, whether that is its own upstream or not.
    pub upstream: Option<Upstream>,
}

/// The remote branch that a local branch follows.
#[derive(Debug, Clone)]
pub struct Upstream {
    pub remote: String,
    /// The name of the branch on the remote.
    pub name: String,
    /// The last known commit. `None` when the remote branch was deleted.
    pub tip: Option<Oid>,
}

impl Upstream {
    /// The short name of the remote-tracking branch, such as `origin/feat`.
    #[must_use]
    pub fn short_name(&self) -> String {
        format!("{}/{}", self.remote, self.name)
    }

    /// Whether the remote branch was deleted.
    pub(crate) fn is_deleted(&self) -> bool {
        self.tip.is_none()
    }
}

/// A remote-tracking branch.
#[derive(Debug, Clone)]
pub struct RemoteBranch {
    pub remote: String,
    pub name: String,
    pub tip: Oid,
}

/// A ref that could not be read. It must be kept.
#[derive(Debug, Clone)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// What the branches of a repository were when this was read.
#[derive(Debug)]
pub struct Branches {
    pub local: Vec<LocalBranch>,
    /// Remote branches where work lands. Never empty.
    pub targets: Vec<RemoteBranch>,
    /// Local branches that could not be read.
    pub skipped: Vec<Skipped>,
    protected: GlobSet,
}

impl Branches {
    /// `protected` adds names or patterns, such as the protected branches of a host.
    ///
    /// # Errors
    ///
    /// For a repository without a remote or without a target, and for a pattern that cannot be
    /// used.
    pub fn read(repo: &Repo, protected: &[String]) -> Result<Self> {
        let remotes = remotes(repo)?;
        if remotes.is_empty() {
            return Err(Error::NoRemote);
        }
        let (target_patterns, mut protected_patterns) = configured_patterns(repo, protected)?;
        let (targets, default_names) = targets(repo, &remotes, &glob_set(&target_patterns)?)?;
        if targets.is_empty() {
            return Err(Error::NoTarget);
        }
        // A branch with the name of a target is protected.
        protected_patterns.extend(target_patterns);
        let names = default_names
            .iter()
            .chain(targets.iter().map(|target| &target.name));
        protected_patterns.extend(names.map(|name| globset::escape(name)));
        let (local, skipped) = local_branches(repo)?;
        Ok(Self {
            local,
            targets,
            skipped,
            protected: glob_set(&protected_patterns)?,
        })
    }

    /// Whether a branch of this name is never deleted, merged into, rebased or pushed.
    #[must_use]
    pub fn is_protected(&self, name: &str) -> bool {
        self.protected.is_match(name)
    }

    /// The upstream of a branch, if it has the same name and is not protected.
    #[must_use]
    pub fn own_upstream<'a>(&self, branch: &'a LocalBranch) -> Option<&'a Upstream> {
        branch
            .upstream
            .as_ref()
            .filter(|upstream| upstream.name == branch.name && !self.is_protected(&upstream.name))
    }

    /// The commits that are reachable from `tip` but from no target, newest first.
    ///
    /// # Errors
    ///
    /// When the history cannot be read.
    pub fn unlanded(&self, repo: &Repo, tip: Oid) -> Result<Vec<Oid>> {
        self.walk_unlanded(repo, tip, None)
    }

    /// As [`Self::unlanded`], without what is reachable from `kept`.
    pub(crate) fn walk_unlanded(
        &self,
        repo: &Repo,
        tip: Oid,
        kept: Option<Oid>,
    ) -> Result<Vec<Oid>> {
        let mut walk = repo.history().revwalk()?;
        walk.set_sorting(git2::Sort::TOPOLOGICAL)?;
        walk.push(tip)?;
        for hidden in self.targets.iter().map(|target| target.tip).chain(kept) {
            walk.hide(hidden)?;
        }
        Ok(walk.collect::<std::result::Result<_, _>>()?)
    }
}

/// The patterns of targets and of protected branches: built in, configured and `protected`.
fn configured_patterns(repo: &Repo, protected: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let mut target_patterns: Vec<String> = BUILT_IN.map(str::to_string).to_vec();
    let mut protected_patterns = protected.to_vec();
    for (key, value) in repo.config(r"^workpot-git\.(target|protected)$")? {
        match key.as_str() {
            TARGET_KEY => target_patterns.push(value),
            PROTECTED_KEY => protected_patterns.push(value),
            _ => {}
        }
    }
    Ok((target_patterns, protected_patterns))
}

/// Git's own reading of patterns for branch names: `*` also matches `/`.
fn glob_set(patterns: &[String]) -> Result<GlobSet> {
    let unusable = |pattern: &str, e: &globset::Error| Error::Pattern {
        pattern: pattern.to_string(),
        reason: e.kind().to_string(),
    };
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        set.add(Glob::new(pattern).map_err(|e| unusable(pattern, &e))?);
    }
    set.build().map_err(|e| unusable(&patterns.join(" "), &e))
}

pub(crate) fn remotes(repo: &Repo) -> Result<Vec<String>> {
    let printed = repo.read(&["remote"])?;
    Ok(String::from_utf8_lossy(&printed)
        .lines()
        .map(str::to_string)
        .collect())
}

/// The fields of every ref under `prefix`. `None` for a ref that is not valid UTF-8.
fn refs(repo: &Repo, prefix: &str, fields: &str) -> Result<Vec<(String, Option<Vec<String>>)>> {
    let format = format!("--format=%(refname)%00{fields}");
    let printed = repo.read(&["for-each-ref", &format, prefix])?;
    Ok(printed
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields = std::str::from_utf8(line)
                .ok()
                .map(|line| line.split('\0').skip(1).map(str::to_string).collect());
            let name = line.split(|byte| *byte == 0).next().unwrap_or_default();
            (String::from_utf8_lossy(name).into_owned(), fields)
        })
        .collect())
}

/// A remote and the name of its default branch.
type DefaultBranch = (String, String);

/// The targets, and the names of the default branches.
fn targets(
    repo: &Repo,
    remotes: &[String],
    wanted: &GlobSet,
) -> Result<(Vec<RemoteBranch>, Vec<String>)> {
    let (mut branches, defaults) = remote_branches(repo, remotes)?;
    branches.retain(|branch| {
        wanted.is_match(&branch.name)
            || defaults
                .iter()
                .any(|(remote, name)| *remote == branch.remote && *name == branch.name)
    });
    Ok((
        branches,
        defaults.into_iter().map(|(_, name)| name).collect(),
    ))
}

/// Every remote-tracking branch, and the default branch of each remote.
fn remote_branches(
    repo: &Repo,
    remotes: &[String],
) -> Result<(Vec<RemoteBranch>, Vec<DefaultBranch>)> {
    let mut branches = Vec::new();
    let mut defaults = Vec::new();
    for (refname, fields) in refs(repo, REMOTES, "%(objectname)%00%(symref)")? {
        let Some([tip, points_to]) = fields.as_deref() else {
            log::warn!("cannot read the remote branch {refname}: its name is not UTF-8");
            continue;
        };
        let Some((remote, name)) = split_remote(&refname, remotes) else {
            continue;
        };
        if name == "HEAD" {
            if let Some((_, default)) = split_remote(points_to, remotes) {
                defaults.push((remote.to_string(), default.to_string()));
            }
        } else if points_to.is_empty() {
            branches.push(RemoteBranch {
                remote: remote.to_string(),
                name: name.to_string(),
                tip: Oid::from_str(tip)?,
            });
        }
    }
    Ok((branches, defaults))
}

/// The remote and the branch of a remote-tracking ref. A remote can have a `/` in its name.
fn split_remote<'a>(refname: &'a str, remotes: &'a [String]) -> Option<(&'a str, &'a str)> {
    let short = refname.strip_prefix(REMOTES)?;
    remotes
        .iter()
        .filter_map(|remote| {
            let name = short.strip_prefix(remote)?.strip_prefix('/')?;
            Some((remote.as_str(), name))
        })
        .max_by_key(|(remote, _)| remote.len())
}

fn local_branches(repo: &Repo) -> Result<(Vec<LocalBranch>, Vec<Skipped>)> {
    let tracked = tracked_tips(repo)?;
    let format =
        "%(objectname)%00%(symref)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)";
    let mut local = Vec::new();
    let mut skipped = Vec::new();
    for (refname, fields) in refs(repo, HEADS, format)? {
        let name = refname.strip_prefix(HEADS).unwrap_or(&refname);
        let Some([tip, points_to, tracking, remote, remote_ref]) = fields.as_deref() else {
            skipped.push(Skipped {
                name: name.to_string(),
                reason: "its name or its upstream is not UTF-8".to_string(),
            });
            continue;
        };
        // Another name for a branch, not a branch.
        if !points_to.is_empty() {
            continue;
        }
        let upstream = upstream_of([tracking, remote, remote_ref], &tracked)?;
        local.push(LocalBranch {
            name: name.to_string(),
            tip: Oid::from_str(tip)?,
            upstream,
        });
    }
    Ok((local, skipped))
}

/// The full name and the commit of each remote-tracking branch.
fn tracked_tips(repo: &Repo) -> Result<Vec<(String, String)>> {
    Ok(refs(repo, REMOTES, "%(objectname)")?
        .into_iter()
        .filter_map(|(name, fields)| Some((name, fields?.into_iter().next()?)))
        .collect())
}

/// The remote branch in what `for-each-ref` says of the upstream. `tracked` holds the commit of
/// each remote-tracking branch.
fn upstream_of(
    [tracking, remote, remote_ref]: [&str; 3],
    tracked: &[(String, String)],
) -> Result<Option<Upstream>> {
    // A local branch as the upstream is no remote branch.
    let Some(on_remote) = remote_ref
        .strip_prefix(HEADS)
        .filter(|_| tracking.starts_with(REMOTES))
    else {
        return Ok(None);
    };
    let known = tracked.iter().find(|(name, _)| name == tracking);
    Ok(Some(Upstream {
        remote: remote.to_string(),
        name: on_remote.to_string(),
        tip: known.map(|(_, tip)| Oid::from_str(tip)).transpose()?,
    }))
}
