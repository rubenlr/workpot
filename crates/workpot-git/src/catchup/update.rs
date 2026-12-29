//! The step from the own upstream. It does what `git pull` does, but never brings back commits
//! that somebody has taken off the remote branch, and does not merge commits that the local branch
//! has dropped. A branch that is only behind is fast-forwarded, as `git pull` does, even when it
//! dropped some of those commits before the remote added to them.

use super::plan::Skip;
use crate::branches::{Branches, RemoteBranch, Upstream};
use crate::reflog;
use crate::refs::{HEADS, REMOTES};
use crate::repo::Repo;
use crate::{Oid, Result};
use std::collections::HashSet;

/// What `git push` writes into the reflog of the remote-tracking branch.
const BY_PUSH: &str = "update by push";

pub(super) enum Update {
    Nothing,
    /// The branch is only behind.
    FastForward,
    /// Both have moved on.
    Merge,
    Skip(Skip),
}

/// A change of the remote-tracking branch.
struct Change {
    old: Oid,
    new: Oid,
    /// Whether a push from here made it.
    pushed: bool,
}

#[derive(Clone, Copy)]
pub(super) struct FromUpstream<'r> {
    pub(super) repo: &'r Repo,
    pub(super) branches: &'r Branches,
    pub(super) branch: &'r str,
    pub(super) tip: Oid,
    pub(super) upstream: &'r Upstream,
    /// The remote branches before the fetch.
    pub(super) before: &'r [RemoteBranch],
}

impl FromUpstream<'_> {
    /// `theirs_tip` is the upstream as it is now.
    pub(super) fn update(&self, theirs_tip: Oid) -> Result<Update> {
        let earlier = self.changes()?;
        if self.taken_off(&earlier, theirs_tip)? {
            return Ok(Update::Skip(Skip::Removed {
                upstream: self.upstream.short_name(),
                reset: self.all_were_there(&earlier, theirs_tip)?,
            }));
        }
        let theirs = self.walk(&[theirs_tip], &[self.tip])?;
        if theirs.is_empty() {
            return Ok(Update::Nothing);
        }
        let had = self.had()?;
        if theirs.iter().all(|commit| had.contains(commit)) {
            return Ok(Update::Nothing);
        }
        if self.repo.contains(theirs_tip, self.tip)? {
            return Ok(Update::FastForward);
        }
        let open = self.walk(&[theirs_tip], &self.targets())?;
        let unlanded: HashSet<&Oid> = open.iter().collect();
        if theirs
            .iter()
            .any(|commit| had.contains(commit) && unlanded.contains(commit))
        {
            return Ok(Update::Skip(Skip::Rewritten {
                upstream: self.upstream.short_name(),
            }));
        }
        match self.repo.history().merge_base(self.tip, theirs_tip) {
            Ok(_) => Ok(Update::Merge),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(Update::Skip(Skip::Unrelated {
                with: self.upstream.short_name(),
            })),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether a change of the upstream that was no push from here took commits off it that
    /// [`Self::tip`] has.
    pub(super) fn was_taken_off(&self, theirs_tip: Oid) -> Result<bool> {
        self.taken_off(&self.changes()?, theirs_tip)
    }

    /// Whether commits of the branch can have been taken off the upstream where no reflog shows
    /// it: git deletes the one of a remote-tracking branch with the branch. So it is when its
    /// oldest entry created it, other than by a push from here, and the branch had commits by
    /// then that `theirs_tip` and the targets do not have.
    pub(super) fn may_have_been_removed(&self, theirs_tip: Oid) -> Result<bool> {
        Ok(!self.maybe_removed(theirs_tip)?.is_empty())
    }

    /// The commits that [`Self::may_have_been_removed`] is about.
    pub(super) fn maybe_removed(&self, theirs_tip: Oid) -> Result<Vec<Oid>> {
        let Some(first) = reflog::entries(self.repo, &self.upstream.tracking)?.pop() else {
            return Ok(Vec::new());
        };
        if !first.old.is_zero() || first.message == BY_PUSH {
            return Ok(Vec::new());
        }
        let mut hidden = self.targets();
        hidden.push(theirs_tip);
        let open = self.walk(&[self.tip], &hidden)?;
        let log = reflog::entries(self.repo, &format!("{HEADS}{}", self.branch))?;
        // Without the entries from back then, the dates of the commits have to say it.
        let reaches_back = log
            .last()
            .is_some_and(|entry| entry.old.is_zero() || entry.time <= first.time);
        if !reaches_back {
            let history = self.repo.history();
            let mut removed = Vec::new();
            for commit in open {
                if history.find_commit(commit)?.time().seconds() <= first.time {
                    removed.push(commit);
                }
            }
            return Ok(removed);
        }
        let tips: Vec<Oid> = log
            .iter()
            .filter(|entry| entry.time <= first.time)
            .flat_map(|entry| [entry.old, entry.new])
            .filter(|tip| self.repo.has_commit(*tip))
            .collect();
        let had: HashSet<Oid> = self.walk(&tips, &hidden)?.into_iter().collect();
        Ok(open
            .into_iter()
            .filter(|commit| had.contains(commit))
            .collect())
    }

    /// Every change that the reflog of the remote-tracking branch knows, and the one of this
    /// fetch, which there is no reflog for when it is turned off.
    fn changes(&self) -> Result<Vec<Change>> {
        let tracking = &self.upstream.tracking;
        let mut changes: Vec<Change> = reflog::entries(self.repo, tracking)?
            .into_iter()
            .map(|entry| Change {
                old: entry.old,
                new: entry.new,
                pushed: entry.message == BY_PUSH,
            })
            .collect();
        let before = self
            .before
            .iter()
            .find(|b| format!("{REMOTES}{}/{}", b.remote, b.name) == *tracking);
        if let (Some(before), Some(now)) = (before, self.upstream.tip)
            && before.tip != now
            // A push from another run between the two would be in the reflog.
            && !changes
                .iter()
                .any(|c| c.pushed && c.old == before.tip && c.new == now)
        {
            changes.push(Change {
                old: before.tip,
                new: now,
                pushed: false,
            });
        }
        Ok(changes)
    }

    /// Whether a change that was no push from here took commits off the remote branch that the
    /// local one still has. Commits that a target has come with the bases anyway.
    fn taken_off(&self, changes: &[Change], theirs: Oid) -> Result<bool> {
        Ok(!self.commits_taken_off(changes, theirs)?.is_empty())
    }

    /// The commits of [`Self::tip`] that [`Self::was_taken_off`] is about.
    pub(super) fn taken_off_commits(&self, theirs: Oid) -> Result<Vec<Oid>> {
        self.commits_taken_off(&self.changes()?, theirs)
    }

    /// Every commit that was taken off the upstream and is neither there now nor on a target,
    /// whether [`Self::tip`] has it or not.
    pub(super) fn all_taken_off(&self, theirs: Oid) -> Result<Vec<Oid>> {
        self.removed_by(&self.changes()?, theirs)
    }

    fn commits_taken_off(&self, changes: &[Change], theirs: Oid) -> Result<Vec<Oid>> {
        let mut taken = Vec::new();
        for commit in self.removed_by(changes, theirs)? {
            if self.repo.contains(self.tip, commit)? {
                taken.push(commit);
            }
        }
        Ok(taken)
    }

    fn removed_by(&self, changes: &[Change], theirs: Oid) -> Result<Vec<Oid>> {
        let mut taken = Vec::new();
        for &Change { old, new, pushed } in changes {
            // Without the old tip, nothing local can depend on what it had.
            if pushed || !self.repo.has_commit(old) {
                continue;
            }
            let mut hidden = self.targets();
            hidden.push(theirs);
            // Gone when `gc` has pruned it: what it took off is judged by the tips of now.
            if self.repo.has_commit(new) {
                if self.repo.contains(new, old)? {
                    continue;
                }
                hidden.push(new);
            }
            taken.extend(self.walk(&[old], &hidden)?);
        }
        Ok(taken)
    }

    /// Whether every local commit was on the remote once, as after a rebase on another computer.
    fn all_were_there(&self, changes: &[Change], theirs: Oid) -> Result<bool> {
        let tips: Vec<Oid> = changes
            .iter()
            .flat_map(|c| [c.old, c.new])
            .filter(|tip| self.repo.has_commit(*tip))
            .collect();
        let mut hidden = self.targets();
        hidden.extend(tips);
        hidden.push(theirs);
        Ok(self.walk(&[self.tip], &hidden)?.is_empty())
    }

    /// The commits that the local branch has had and does not have now.
    fn had(&self) -> Result<HashSet<Oid>> {
        let tips: Vec<Oid> = reflog::entries(self.repo, &format!("{HEADS}{}", self.branch))?
            .into_iter()
            .flat_map(|entry| [entry.old, entry.new])
            .filter(|tip| self.repo.has_commit(*tip))
            .collect();
        Ok(self.walk(&tips, &[self.tip])?.into_iter().collect())
    }

    pub(super) fn targets(&self) -> Vec<Oid> {
        self.branches.targets.iter().map(|t| t.tip).collect()
    }

    fn walk(&self, from: &[Oid], hidden: &[Oid]) -> Result<Vec<Oid>> {
        let mut walk = self.repo.history().revwalk()?;
        for tip in from {
            walk.push(*tip)?;
        }
        for tip in hidden {
            walk.hide(*tip)?;
        }
        Ok(walk.collect::<std::result::Result<_, _>>()?)
    }
}
