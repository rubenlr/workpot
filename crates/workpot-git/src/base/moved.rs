//! Rule 3, a branch that was moved since it was created: R was taken off the source while that
//! still has the commit R was created at, or a rebase or a reset put R on commits of another
//! branch that the source does not have, such as a feature that was rebased onto a release. The
//! source is then in doubt.

use super::reflogs::BranchReflog;
use super::source::Start;
use super::{Finder, Subject};
use crate::{Oid, Result};

impl Finder<'_> {
    /// Whether R was taken off the source since it was created: it lacks the commit it was
    /// created at, while the source, which is not finished, still has it.
    pub(super) fn moved_off(&mut self, subject: &Subject, start: &Start) -> Result<bool> {
        let Start { name, at } = start;
        let at = *at;
        if self.repo.history().find_commit(at).is_err() || self.contains(subject.tip, at)? {
            return Ok(false);
        }
        let Some(group) = self.group(name) else {
            return Ok(false);
        };
        let tips: Vec<Oid> = group
            .local
            .into_iter()
            .chain(group.remotes.iter().map(|branch| branch.tip))
            .collect();
        for tip in tips {
            if self.contains(tip, at)? {
                return Ok(self.branches.is_protected(name) || !self.finished(name)?);
            }
        }
        Ok(false)
    }

    /// Whether R stands on commits of another branch that the source does not have, because a
    /// rebase or a reset put it there: then that branch may be its base now.
    pub(super) fn moved_onto(&mut self, subject: &Subject, start: &Start) -> Result<bool> {
        let Some(own) = subject.local_name() else {
            return Ok(false);
        };
        // A finished source gives way to its own bases. When it cannot be told, that is said there.
        if !self.branches.is_protected(&start.name)
            && !matches!(self.finished(&start.name), Ok(false))
        {
            return Ok(false);
        }
        let theirs = self.of_the_source(start)?;
        let log = self.branch_reflog(own)?;
        Ok(self.stands_on_target(subject, &start.name, &theirs, &log)?
            || self.put_on_another(subject, &start.name, &theirs, &log)?)
    }

    /// The tips that hold what the source has or had, and the commit that R was created at.
    fn of_the_source(&mut self, start: &Start) -> Result<Vec<Oid>> {
        let mut theirs: Vec<Oid> = self.counted_tips(&start.name)?.all().collect();
        if let Some(group) = self.group(&start.name) {
            theirs.extend(group.local);
            theirs.extend(group.remotes.iter().map(|branch| branch.tip));
        }
        if self.repo.history().find_commit(start.at).is_ok() {
            theirs.push(start.at);
        }
        Ok(theirs)
    }

    /// A target counts with whatever brought R onto it, but not with what R made or merged itself.
    fn stands_on_target(
        &mut self,
        subject: &Subject,
        source: &str,
        theirs: &[Oid],
        log: &BranchReflog,
    ) -> Result<bool> {
        for commit in self.on_targets(subject, source)? {
            // Newest first: what is below one of the source is of the source too.
            if self.in_one_of(theirs, commit)? {
                break;
            }
            if !log.made.contains(&commit) && !self.fast_forwarded_to(log, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Any other branch counts when the reflog of R says that R was put on it.
    fn put_on_another(
        &mut self,
        subject: &Subject,
        source: &str,
        theirs: &[Oid],
        log: &BranchReflog,
    ) -> Result<bool> {
        let Some(own) = subject.local_name() else {
            return Ok(false);
        };
        for commit in log.put_on.iter().copied() {
            if log.made.contains(&commit)
                || self.repo.history().find_commit(commit).is_err()
                || !self.contains(subject.tip, commit)?
                || self.in_one_of(theirs, commit)?
            {
                continue;
            }
            if self.on_another(commit, own, source)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The commits of the first-parent chain of R that are on that of a target but `source`.
    fn on_targets(&mut self, subject: &Subject, source: &str) -> Result<Vec<Oid>> {
        let tips: Vec<Oid> = self
            .branches
            .targets
            .iter()
            .filter(|target| target.name != source)
            .map(|target| target.tip)
            .collect();
        let mut chains = Vec::new();
        for tip in tips {
            chains.push(self.chain(tip)?);
        }
        let mut on = self.first_parents(subject.tip)?;
        on.retain(|commit| chains.iter().any(|chain| chain.contains(commit)));
        Ok(on)
    }

    fn fast_forwarded_to(&self, log: &BranchReflog, commit: Oid) -> Result<bool> {
        for forward in &log.forwards {
            if self.contains(forward.new, commit)? && !self.contains(forward.old, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn in_one_of(&self, tips: &[Oid], commit: Oid) -> Result<bool> {
        for tip in tips {
            if self.contains(*tip, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether `commit` is on the first-parent chain of a branch that is neither R, the source,
    /// a target nor made from R.
    fn on_another(&mut self, commit: Oid, own: &str, source: &str) -> Result<bool> {
        let names: Vec<String> = self
            .groups
            .keys()
            .filter(|name| *name != own && *name != source)
            .filter(|name| !self.branches.is_protected(name))
            .cloned()
            .collect();
        for name in names {
            match self.has_on_chain_apart(&name, commit, own) {
                Ok(false) => {}
                Ok(true) => return Ok(true),
                // It might be the one: that is a doubt.
                Err(e) => {
                    self.not_judged(&name, &e);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn has_on_chain_apart(&mut self, name: &str, commit: Oid, own: &str) -> Result<bool> {
        for tip in self.counted_tips(name)?.current {
            if self.chain(tip)?.contains(&commit) {
                return Ok(!self.made_from(name, own)?);
            }
        }
        Ok(false)
    }
}
