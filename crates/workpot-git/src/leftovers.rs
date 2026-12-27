//! Labels the local branches that are not protected.

use crate::branches::{Branches, HEADS, LocalBranch, Skipped, Upstream};
use crate::reflog;
use crate::repo::Repo;
use crate::{Oid, Result};

/// What is left of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// All its commits are in a target, and it had work of its own.
    Merged,
    /// Its own upstream was deleted, but nothing proves that the work landed.
    Gone,
    /// No unlanded commits, and no sign that it ever had work. `dropped` is the last commit of
    /// those that a reset or `git branch -f` took off the branch, and that no target contains.
    New { dropped: Option<Oid> },
    /// Unlanded commits and no own upstream.
    Local,
    /// Unlanded commits and an own upstream.
    Tracked,
}

impl Label {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::Gone => "gone",
            Self::New { .. } => "new",
            Self::Local => "local",
            Self::Tracked => "tracked",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Leftover {
    pub name: String,
    pub tip: Oid,
    pub label: Label,
    /// Such as `origin/feat`, whether it still exists or not.
    pub own_upstream: Option<String>,
}

#[derive(Debug)]
pub struct Listing {
    /// In the order of their names.
    pub branches: Vec<Leftover>,
    /// Branches that could not be judged, and must be kept.
    pub skipped: Vec<Skipped>,
}

/// Every local branch that is not protected, each with one label.
#[must_use]
pub fn list(repo: &Repo, branches: &Branches) -> Listing {
    let mut listing = Listing {
        branches: Vec::new(),
        skipped: branches.skipped.clone(),
    };
    for branch in &branches.local {
        if branches.is_protected(&branch.name) {
            continue;
        }
        match judge(repo, branches, branch) {
            Ok(leftover) => listing.branches.push(leftover),
            Err(e) => listing.skipped.push(Skipped {
                name: branch.name.clone(),
                reason: e.to_string(),
            }),
        }
    }
    listing
}

fn judge(repo: &Repo, branches: &Branches, branch: &LocalBranch) -> Result<Leftover> {
    let upstream = branches.own_upstream(branch);
    let gone = upstream.is_some_and(Upstream::is_deleted);
    let label = if branches.unlanded(repo, branch.tip)?.is_empty() {
        label_landed(repo, branches, &branch.name, gone)?
    } else {
        label_unlanded(upstream)
    };
    Ok(Leftover {
        name: branch.name.clone(),
        tip: branch.tip,
        label,
        own_upstream: upstream.map(Upstream::short_name),
    })
}

/// The label of a branch with unlanded commits.
fn label_unlanded(own_upstream: Option<&Upstream>) -> Label {
    match own_upstream {
        Some(upstream) if upstream.is_deleted() => Label::Gone,
        Some(_) => Label::Tracked,
        None => Label::Local,
    }
}

/// The label of a branch without unlanded commits. `gone`: its own upstream was deleted.
fn label_landed(repo: &Repo, branches: &Branches, name: &str, gone: bool) -> Result<Label> {
    let mut made_commit = false;
    for entry in reflog::entries(repo, &format!("{HEADS}{name}"))? {
        if entry.made_commit() {
            made_commit = true;
            break;
        }
        if entry.moved_by_hand() && dropped_work(repo, branches, &entry) {
            return Ok(Label::New {
                dropped: Some(entry.old),
            });
        }
    }
    Ok(if gone || made_commit {
        Label::Merged
    } else {
        Label::New { dropped: None }
    })
}

/// Whether the move took the branch off commits that no target contains.
fn dropped_work(repo: &Repo, branches: &Branches, entry: &reflog::Entry) -> bool {
    match branches.walk_unlanded(repo, entry.old, Some(entry.new)) {
        Ok(dropped) => !dropped.is_empty(),
        // The commits may be gone by now. Without them nothing shows that they had landed.
        Err(e) => {
            log::warn!("cannot read what {} was: {e}", entry.old);
            true
        }
    }
}
