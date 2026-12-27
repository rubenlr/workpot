//! Labels the local branches that are not protected.

use crate::branches::{Branches, LocalBranch, Skipped, Upstream};
use crate::landed::{Checker, How, Proof};
use crate::reflog;
use crate::refs::HEADS;
use crate::repo::Repo;
use crate::unattended::printable;
use crate::{Oid, Result};
use std::collections::HashSet;

/// What is left of a branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Label {
    /// All its commits are in a target, as they are or rebased, and it had work of its own.
    Merged,
    /// The whole change is in a target.
    Squashed,
    /// Lower branch of a stack whose upper branch is `Squashed`.
    Stacked,
    /// Its own upstream was deleted, but nothing proves that the work landed.
    Gone,
    /// No unlanded commits, and no sign that it ever had work. `dropped` is the last commit of
    /// those that a reset, `git branch -f` or another forced move took off the branch, and that no
    /// target contains.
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
            Self::Squashed => "squashed",
            Self::Stacked => "stacked",
            Self::Gone => "gone",
            Self::New { .. } => "new",
            Self::Local => "local",
            Self::Tracked => "tracked",
        }
    }

    /// Whether the work of the branch landed, so that it can be deleted.
    #[must_use]
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Merged | Self::Squashed | Self::Stacked)
    }

    /// Whether the label says that the branch has unlanded commits and nothing more.
    fn is_unproven(self) -> bool {
        matches!(self, Self::Gone | Self::Local | Self::Tracked)
    }

    fn proven(how: How) -> Self {
        match how {
            How::Rebased => Self::Merged,
            How::Squashed => Self::Squashed,
            How::Stacked => Self::Stacked,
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
    /// How and where the unlanded commits of the branch landed.
    pub proof: Option<Proof>,
}

#[derive(Debug)]
pub struct Listing {
    /// In the order of their names.
    pub branches: Vec<Leftover>,
    /// Branches that could not be judged, and must be kept.
    pub skipped: Vec<Skipped>,
    /// Listed branches for which a check for a rebase or a squash failed. Their labels say less
    /// than they could.
    pub unchecked: Vec<Skipped>,
}

/// Every local branch that is not protected, each with one label.
#[must_use]
pub fn list(repo: &Repo, branches: &Branches) -> Listing {
    let mut listing = Listing {
        branches: Vec::new(),
        skipped: branches.skipped.clone(),
        unchecked: Vec::new(),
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
    find_landed(repo, branches, &mut listing);
    listing
}

/// Give the branches with unlanded commits the label of what proves that they landed.
fn find_landed(repo: &Repo, branches: &Branches, listing: &mut Listing) {
    let Listing {
        branches: listed,
        unchecked,
        ..
    } = listing;
    if !listed.iter().any(|branch| branch.label.is_unproven()) {
        return;
    }
    let mut checker = match Checker::new(repo, branches) {
        Ok(checker) => checker,
        Err(e) => {
            for branch in listed.iter().filter(|branch| branch.label.is_unproven()) {
                unchecked.push(failed_check(branch, &e));
            }
            return;
        }
    };
    check_unproven(listed, unchecked, |tip| checker.check(tip));
    // A stack is judged when it is known which branches were squashed.
    let uppers: Vec<(Oid, Proof)> = listed
        .iter()
        .filter_map(|branch| Some((branch.tip, branch.proof.clone()?)))
        .collect();
    check_unproven(listed, unchecked, |tip| checker.stacked(tip, &uppers));
    keep_unproven(listed, unchecked);
}

/// Both checks of a branch can fail, and the second one can prove it after the first one failed:
/// each branch is named once, and only when nothing is proven for it.
fn keep_unproven(listed: &[Leftover], unchecked: &mut Vec<Skipped>) {
    let mut wanted: HashSet<&str> = listed
        .iter()
        .filter(|branch| branch.proof.is_none())
        .map(|branch| branch.name.as_str())
        .collect();
    unchecked.retain(|failed| wanted.remove(failed.name.as_str()));
}

/// Ask `check` about each branch that nothing is proven for yet.
fn check_unproven(
    listed: &mut [Leftover],
    unchecked: &mut Vec<Skipped>,
    mut check: impl FnMut(Oid) -> Result<Option<Proof>>,
) {
    for branch in listed
        .iter_mut()
        .filter(|branch| branch.label.is_unproven())
    {
        match check(branch.tip) {
            Ok(Some(proof)) => {
                branch.label = Label::proven(proof.how);
                branch.proof = Some(proof);
            }
            Ok(None) => {}
            Err(e) => unchecked.push(failed_check(branch, &e)),
        }
    }
}

fn failed_check(branch: &Leftover, error: &crate::Error) -> Skipped {
    Skipped {
        name: branch.name.clone(),
        reason: error.to_string(),
    }
}

pub(crate) fn judge(repo: &Repo, branches: &Branches, branch: &LocalBranch) -> Result<Leftover> {
    let upstream = branches.own_upstream(branch);
    let label = if branches.unlanded(repo, branch.tip)?.is_empty() {
        match label_by_reflog(repo, branches, &branch.name)? {
            // A branch whose own upstream is gone had work, whatever its reflog shows.
            Label::New { dropped: None } if upstream.is_some_and(Upstream::is_deleted) => {
                Label::Merged
            }
            label => label,
        }
    } else {
        label_unlanded(upstream)
    };
    Ok(Leftover {
        name: branch.name.clone(),
        tip: branch.tip,
        label,
        own_upstream: upstream.map(Upstream::short_name),
        proof: None,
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

/// The label of a branch without unlanded commits, as far as its reflog tells.
fn label_by_reflog(repo: &Repo, branches: &Branches, name: &str) -> Result<Label> {
    let mut made_commit = false;
    for entry in reflog::entries(repo, &format!("{HEADS}{name}"))? {
        if entry.made_commit() {
            made_commit = true;
            break;
        }
        if entry.copied() {
            break;
        }
        if entry.can_drop_work() && dropped_work(repo, branches, &entry) {
            return Ok(Label::New {
                dropped: Some(entry.old),
            });
        }
    }
    Ok(if made_commit {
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
            let reason = printable(&e.to_string());
            log::warn!("cannot read what {} was: {reason}", entry.old);
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::branches::RemoteBranch;

    #[test]
    fn a_branch_is_unchecked_once_and_only_without_proof() {
        let branch = |name: &str, proof: Option<Proof>| Leftover {
            name: name.to_string(),
            tip: Oid::ZERO_SHA1,
            label: Label::Local,
            own_upstream: None,
            proof,
        };
        let proof = Proof {
            how: How::Stacked,
            target: RemoteBranch {
                remote: "origin".to_string(),
                name: "main".to_string(),
                tip: Oid::ZERO_SHA1,
            },
            commit: None,
        };
        let failed = |name: &str, reason: &str| Skipped {
            name: name.to_string(),
            reason: reason.to_string(),
        };
        let listed = [branch("twice", None), branch("proven", Some(proof))];
        let mut unchecked = vec![
            failed("twice", "first"),
            failed("proven", "first"),
            failed("twice", "second"),
        ];

        keep_unproven(&listed, &mut unchecked);

        let left: Vec<_> = unchecked
            .iter()
            .map(|skipped| (skipped.name.as_str(), skipped.reason.as_str()))
            .collect();
        assert_eq!(left, [("twice", "first")]);
    }
}
