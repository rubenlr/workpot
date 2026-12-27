//! One base of R: the ref that speaks for it, and the fork commit.
//!
//! Rewritten parent: a base that was rebased or amended may share nothing any more, so its
//! earlier tips count too, but only those that an amend or a rebase replaced.

use super::direct::{Direct, Link};
use super::names::Speaks;
use super::{Ambiguity, Doubt, Finder, Note, Reason, Subject, candidate};
use crate::{Oid, Result};

/// A base to be added.
pub(super) struct Wanted<'w> {
    pub(super) name: &'w str,
    pub(super) reason: Reason,
    /// Its place among the bases that nothing else orders: the merge or the line of the config.
    pub(super) position: usize,
}

impl Finder<'_> {
    /// Add the base `wanted` to `into`, or say why it cannot be.
    pub(super) fn link(
        &mut self,
        subject: &Subject,
        wanted: &Wanted<'_>,
        into: &mut Direct,
    ) -> Result<()> {
        let name = wanted.name;
        match self.speaks(subject.tip, name, subject.remote.as_deref())? {
            Speaks::One(refname, tip) => {
                let tips = self.base_tips(subject, name, tip, &wanted.reason)?;
                match self.fork(subject.tip, &tips)? {
                    Some(fork) => into.links.push(Link {
                        branch: name.to_string(),
                        refname,
                        tip,
                        fork,
                        reason: wanted.reason.clone(),
                        position: wanted.position,
                        joined: matches!(wanted.reason, Reason::Joined(_)),
                        finished: Vec::new(),
                    }),
                    None => into.notes.push(Note::NoCommonHistory {
                        name: Some(name.to_string()),
                    }),
                }
            }
            Speaks::Diverged(candidates) => into.ambiguous.push(Ambiguity {
                doubt: Doubt::Ref(name.to_string()),
                candidates,
            }),
            Speaks::Nothing => into.notes.push(Note::SourceGone {
                name: name.to_string(),
            }),
        }
        Ok(())
    }

    /// The tips that give the fork commit with the base `name`, whose ref is at `tip`.
    pub(super) fn base_tips(
        &mut self,
        subject: &Subject,
        name: &str,
        tip: Oid,
        reason: &Reason,
    ) -> Result<Vec<Oid>> {
        // A target is taken as it is: its history is not rewritten.
        if self.is_target(name) {
            return Ok(vec![tip]);
        }
        let counted = self.counted_tips(name)?;
        let mut tips = vec![tip];
        // Another tip that holds all of R, an earlier one or that of a remote, would leave R
        // without work of its own, though the ref that is merged does not have it. Only a branch
        // that was created from this one and has made no commit since says that this is so.
        let without_work = *reason == Reason::CreatedFrom && !self.committed(subject)?;
        for other in counted.current.into_iter().chain(counted.earlier) {
            if other != tip && (without_work || !self.contains(other, subject.tip)?) {
                tips.push(other);
            }
        }
        Ok(tips)
    }

    /// The candidate that the branch `name` would be.
    pub(super) fn candidate_for(
        &mut self,
        subject: &Subject,
        name: &str,
        into: &mut Vec<super::Candidate>,
    ) -> Result<()> {
        match self.speaks(subject.tip, name, subject.remote.as_deref())? {
            Speaks::One(refname, tip) => {
                let fork = self.fork(subject.tip, &[tip])?;
                into.push(candidate(&refname, fork));
            }
            Speaks::Diverged(candidates) => into.extend(candidates),
            Speaks::Nothing => {}
        }
        Ok(())
    }
}
