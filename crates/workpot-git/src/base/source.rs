//! Rule 3: the source is the branch that R was created from, according to the reflog. It is a
//! base also when it contains R or has moved on. When R was moved off it since, and it still has
//! the commit that R was created at, that is a doubt.

use super::direct::Direct;
use super::link::Link;
use super::{Finder, Note, Subject};
use crate::{Oid, Result};
use std::collections::HashSet;

/// The branch that the reflog says R was created from.
pub(super) struct Start {
    pub(super) name: String,
    /// The commit that R was created at.
    pub(super) at: Oid,
}

/// What the reflog says about where R started.
pub(super) enum Source {
    Branch(Start),
    /// The branch no longer exists.
    Gone(Start),
    /// Nothing, or a commit, a tag or another copy of R: rule 5 finds the source.
    Unsaid,
}

impl Finder<'_> {
    pub(super) fn source(&mut self, subject: &Subject) -> Result<Source> {
        let Some(name) = subject.local_name() else {
            return Ok(Source::Unsaid);
        };
        let log = self.branch_reflog(name)?;
        let Some(created) = &log.created else {
            return Ok(Source::Unsaid);
        };
        let mut from = self.branch_name(&created.from);
        let at = created.at;
        if let Some(renamed) = self.renamed(&from, at)? {
            from = renamed;
        }
        Ok(if from == name {
            Source::Unsaid
        } else if self.group(&from).is_some() {
            Source::Branch(Start { name: from, at })
        } else if self.may_be_a_branch(&created.from) {
            Source::Gone(Start { name: from, at })
        } else {
            Source::Unsaid
        })
    }

    /// Whether the reflogs say that `branch` was made from the branch `of`: created from it or
    /// copied from it, directly or through others.
    pub(super) fn made_from(&mut self, branch: &str, of: &str) -> Result<bool> {
        let mut current = branch.to_string();
        let mut seen = HashSet::new();
        while seen.insert(current.clone()) && !self.branches.is_protected(&current) {
            if self.branch_reflog(&current)?.copied_from.as_deref() == Some(of) {
                return Ok(true);
            }
            let Some(Ok(subject)) = self.subject_named(&current, None)? else {
                break;
            };
            let Source::Branch(Start { name, .. }) = self.source(&subject)? else {
                break;
            };
            if name == of {
                return Ok(true);
            }
            current = name;
        }
        Ok(false)
    }

    /// What the branch `from`, which had the commit `at`, is called now, when it was renamed.
    fn renamed(&mut self, from: &str, at: Oid) -> Result<Option<String>> {
        if self.has(from, at)? {
            return Ok(None);
        }
        let names: Vec<String> = self.branches.local.iter().map(|b| b.name.clone()).collect();
        for name in names {
            let had_the_name = self
                .branch_reflog(&name)?
                .renamed_from
                .iter()
                .any(|w| w == from);
            if had_the_name && self.has(&name, at)? {
                return Ok(Some(name));
            }
        }
        Ok(None)
    }

    /// Whether a ref of the branch `name` has `commit`, now or before an amend or a rebase.
    fn has(&mut self, name: &str, commit: Oid) -> Result<bool> {
        if self.repo.history().find_commit(commit).is_err() {
            return Ok(false);
        }
        let tips = self.counted_tips(name)?;
        for tip in tips.all() {
            if self.contains(tip, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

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

    /// The source was deleted. When its work landed, R's begins after the commit it was created
    /// at, as after any finished base. Else say that it is gone.
    pub(super) fn gone_source(
        &mut self,
        subject: &Subject,
        start: &Start,
        direct: &mut Direct,
    ) -> Result<()> {
        let Start { name, at } = start;
        let at = *at;
        if self.repo.history().find_commit(at).is_err()
            || self.unlanded(at)?.is_empty()
            || !self.contains(subject.tip, at)?
        {
            return Ok(());
        }
        if self.proof(at)?.is_none() {
            direct.notes.push(Note::SourceGone { name: name.clone() });
            return Ok(());
        }
        for link in &mut direct.links {
            if self.contains(at, link.fork)? {
                begin_after(link, name, at);
            }
        }
        Ok(())
    }
}

/// The work of R begins after `at`, the last commit of the finished source `name`.
fn begin_after(link: &mut Link, name: &str, at: Oid) {
    link.fork = at;
    link.finished.insert(0, name.to_string());
}
