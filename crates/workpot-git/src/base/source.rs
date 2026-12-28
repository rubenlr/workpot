//! Rule 3: the source is the branch that R was created from, according to the reflog. It is a
//! base also when it contains R or has moved on. A branch that only has the name of the source,
//! made after that one was deleted, is not it.

use super::direct::Direct;
use super::link::Link;
use super::reflogs::Created;
use super::{Finder, Note, Subject, remote_refname};
use crate::reflog;
use crate::refs::HEADS;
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
        } else if self.group(&from).is_some() && !self.namesake(&from, created)? {
            Source::Branch(Start { name: from, at })
        } else if self.group(&from).is_some() || self.may_be_a_branch(&created.from) {
            Source::Gone(Start { name: from, at })
        } else {
            Source::Unsaid
        })
    }

    /// Whether the branch `name` of now only has the name of the one that R was created from,
    /// which was deleted: the local branch was created anew, and either nothing says that it ever
    /// had the commit R started at, or it is younger than R and that commit is in a target.
    fn namesake(&mut self, name: &str, start: &Created) -> Result<bool> {
        let Some(group) = self.group(name).cloned() else {
            return Ok(false);
        };
        let at = start.at;
        if group.local.is_none() || self.repo.history().find_commit(at).is_err() {
            return Ok(false);
        }
        let mut entries = reflog::entries(self.repo, &format!("{HEADS}{name}"))?;
        // Without its first entry, the reflog cannot tell: it may have expired.
        let Some(born) = entries
            .last()
            .filter(|first| first.old.is_zero() && first.created_from().is_some())
            .map(|first| first.time)
        else {
            return Ok(false);
        };
        if self.has(name, at)? {
            let only_local = group.remotes.is_empty() && !start.from.starts_with("refs/remotes/");
            return Ok(only_local && born > start.time && self.unlanded(at)?.is_empty());
        }
        for branch in &group.remotes {
            if self.contains(branch.tip, at)? {
                return Ok(false);
            }
            entries.extend(reflog::entries(self.repo, &remote_refname(branch))?);
        }
        for tip in entries.iter().flat_map(|entry| [entry.old, entry.new]) {
            let known = !tip.is_zero() && self.repo.history().find_commit(tip).is_ok();
            if known && self.contains(tip, at)? {
                return Ok(false);
            }
        }
        Ok(true)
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
    link.tips.push(at);
    link.parents.push(at);
    link.finished.insert(0, name.to_string());
}
