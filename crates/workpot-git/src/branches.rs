//! The branches of a repository: where work lands, which names are protected, which upstream is a
//! branch's own, and which commits have not landed.

use crate::refs::{local_branches, remote_branches, remotes};
use crate::repo::Repo;
use crate::{Error, Oid, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};

/// Protected and, on a remote, a target, in every repository.
const BUILT_IN: [&str; 3] = ["main", "master", "release/*"];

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
    /// The full name of the remote-tracking branch.
    pub tracking: String,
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
