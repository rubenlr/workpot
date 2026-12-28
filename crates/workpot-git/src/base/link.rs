//! One base of R: the ref that speaks for it, and the fork commit.
//!
//! Rewritten parent: a base that was rebased or amended may share nothing any more, so its
//! earlier tips count too, but only those that an amend or a rebase replaced.

use super::direct::Direct;
use super::names::{Resolved, Speaks};
use super::{Doubt, Finder, Note, Reason, Subject, candidate};
use crate::{Oid, Result};

/// One base.
#[derive(Debug, Clone)]
pub(super) struct Link {
    /// The name of the branch, without a remote.
    pub(super) branch: String,
    pub(super) refname: String,
    pub(super) tip: Oid,
    pub(super) fork: Oid,
    pub(super) reason: Reason,
    pub(super) position: usize,
    /// It sorts with the joined bases, after the source. An explicit one does too.
    pub(super) joined: bool,
    pub(super) finished: Vec<String>,
    /// The tips of the branch, and of the finished ones that it replaced.
    pub(super) tips: Vec<Oid>,
    /// The tips of finished branches that it replaced.
    pub(super) former_tips: Vec<Oid>,
}

impl Resolved {
    /// The base that this ref is.
    pub(super) fn link(self, fork: Oid, reason: Reason, position: usize) -> Link {
        Link {
            branch: self.branch,
            refname: self.refname,
            tip: self.tip,
            fork,
            joined: matches!(reason, Reason::Joined(_) | Reason::Explicit(_)),
            reason,
            position,
            finished: Vec::new(),
            tips: vec![self.tip],
            former_tips: Vec::new(),
        }
    }
}

impl Link {
    /// With every tip that counts for it, not only the one that is merged.
    pub(super) fn with_tips(self, tips: Vec<Oid>) -> Self {
        Self { tips, ..self }
    }
}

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
            Speaks::One(found) => {
                let tips = self.base_tips(subject, &found, &wanted.reason)?;
                match self.fork(subject.tip, &tips)? {
                    Some(fork) => {
                        let link = found.link(fork, wanted.reason.clone(), wanted.position);
                        into.links.push(link.with_tips(tips));
                    }
                    None => into.notes.push(Note::NoCommonHistory {
                        name: Some(name.to_string()),
                    }),
                }
            }
            Speaks::Diverged(candidates) => into.doubt(Doubt::Ref(name.to_string()), candidates),
            Speaks::Nothing => into.notes.push(Note::SourceGone {
                name: name.to_string(),
            }),
        }
        Ok(())
    }

    /// The tips that give the fork commit with the base `found`.
    pub(super) fn base_tips(
        &mut self,
        subject: &Subject,
        found: &Resolved,
        reason: &Reason,
    ) -> Result<Vec<Oid>> {
        let (name, tip) = (found.branch.as_str(), found.tip);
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
        for other in counted.all() {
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
            Speaks::One(found) => {
                let fork = self.fork(subject.tip, &[found.tip])?;
                into.push(candidate(&found.refname, fork));
            }
            Speaks::Diverged(candidates) => into.extend(candidates),
            Speaks::Nothing => {}
        }
        Ok(())
    }
}
