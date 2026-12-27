//! Branches that are built on a finished one.
//!
//! A branch whose commits are all in a target loses nothing by going. A `squashed`, `stacked` or
//! rebased one has commits that no target contains. An **open** branch is **built on** it when it
//! shares any of them, and it is the only place that still says where its own work begins.
//!
//! - Open is every local branch that is not one of the finished ones of the listing, at the commit
//!   that was listed: also a protected one, one that could not be read or checked, and the
//!   detached `HEAD` of a worktree. So several finished branches of one stack do not keep each
//!   other.
//! - It contains the work **as it landed** when it has the commit of the target with which the
//!   work landed. When that commit is not known, because only a simulated merge proved the work,
//!   a merge of the finished branch into what the open one has of the target must change nothing
//!   there.
//!
//! Without both, the finished branch is kept.

use super::worktrees::Worktree;
use super::{Builder, Deleter, Kept};
use crate::landed::{Checker, Proof};
use crate::leftovers::Leftover;
use crate::refs::HEADS;
use crate::{Oid, Result};
use std::collections::HashSet;

impl<'a> Deleter<'a> {
    /// The open work that shares commits with the branch and does not have its work as it landed.
    pub(super) fn built_on(
        &self,
        worktrees: &[Worktree],
        branch: &Leftover,
        proof: &Proof,
    ) -> Result<Option<Kept>> {
        let own: HashSet<Oid> = self
            .branches
            .unlanded(self.repo, branch.tip)?
            .into_iter()
            .collect();
        if own.is_empty() {
            return Ok(None);
        }
        let mut checker = None;
        let mut builders = Vec::new();
        for (builder, tip) in self.open_work(worktrees)? {
            let unlanded = self.branches.unlanded(self.repo, tip)?;
            if !unlanded.iter().any(|commit| own.contains(commit)) {
                continue;
            }
            let has_it = match proof.commit {
                Some(landed) => self.contains(tip, landed)?,
                None => {
                    self.checker(&mut checker)?
                        .taken_has_work(proof.target.tip, tip, branch.tip)?
                }
            };
            if !has_it {
                builders.push(builder);
            }
        }
        Ok((!builders.is_empty()).then(|| Kept::BuiltOn {
            builders,
            target: format!("{}/{}", proof.target.remote, proof.target.name),
        }))
    }

    /// Every local branch that is not one of the finished ones, and every detached `HEAD`.
    fn open_work(&self, worktrees: &[Worktree]) -> Result<Vec<(Builder, Oid)>> {
        let printed = self.repo.read(&[
            "for-each-ref",
            "--format=%(objectname)%00%(symref)%00%(refname)",
            HEADS,
        ])?;
        let mut open = Vec::new();
        for line in printed.split(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(line);
            let mut fields = line.split('\0');
            let (Some(tip), Some(symref), Some(refname)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            // Another name for a branch, not a branch.
            if !symref.is_empty() {
                continue;
            }
            let name = refname.strip_prefix(HEADS).unwrap_or(refname).to_string();
            let entry = (name, Oid::from_str(tip)?);
            if !self.finished.contains(&entry) {
                open.push((Builder::Branch(entry.0), entry.1));
            }
        }
        open.extend(worktrees.iter().filter_map(|worktree| {
            let tip = worktree.head.filter(|_| worktree.branch.is_none())?;
            Some((Builder::DetachedHead(worktree.path.clone()), tip))
        }));
        Ok(open)
    }

    fn contains(&self, tip: Oid, commit: Oid) -> Result<bool> {
        Ok(tip == commit || self.repo.history().graph_descendant_of(tip, commit)?)
    }

    /// The checker in `slot`, made on the first use: most branches need none.
    fn checker<'c>(&self, slot: &'c mut Option<Checker<'a>>) -> Result<&'c Checker<'a>> {
        Ok(match slot {
            Some(checker) => checker,
            None => slot.insert(Checker::new(self.repo, self.branches)?),
        })
    }
}
