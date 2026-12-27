//! What the reflogs add. Rewritten parent: a parent that was rebased or amended may share nothing
//! any more, so its earlier tips count too, but only those that an amend or a rebase replaced. A
//! tip that was left by `git reset` or `git branch -f` does not: that is how people move commits
//! to another branch, and treating them as commits of the parent would drop them.
//!
//! Created from: what the reflog of the branch, or that of `HEAD`, says it was started from.

use super::{Finder, Subject};
use crate::reflog::{self, Entry};
use crate::refs::HEADS;
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// What the reflog of a local branch says about it.
#[derive(Debug, Default)]
pub(super) struct BranchReflog {
    /// Tips that an amend or a rebase replaced.
    replaced: Vec<Replaced>,
    /// Unlanded commits that a reset or another forced move took off the branch.
    taken_off: HashSet<Oid>,
    created_from: Option<String>,
}

#[derive(Debug)]
struct Replaced {
    old: Oid,
    new: Oid,
}

/// The tips of a branch that say which commits are its own.
pub(super) struct Tips {
    pub(super) current: Vec<Oid>,
    pub(super) earlier: Vec<Oid>,
}

impl Finder<'_> {
    /// The tips of the branch `name`, without those that have a commit which was taken off it.
    pub(super) fn counted_tips(&mut self, name: &str) -> Result<Tips> {
        let group = self.group(name).cloned().unwrap_or_default();
        let log = self.branch_reflog(name)?;
        let mut current: Vec<Oid> = group.local.into_iter().collect();
        for branch in &group.remotes {
            if !self.reaches_one_of(branch.tip, &log.taken_off)? {
                current.push(branch.tip);
            }
        }
        current.dedup();
        let mut earlier = Vec::new();
        for replaced in &log.replaced {
            // The replacement can have been taken off too, such as to move it elsewhere.
            if !log.taken_off.contains(&replaced.new)
                && !self.reaches_one_of(replaced.old, &log.taken_off)?
            {
                earlier.push(replaced.old);
            }
        }
        Ok(Tips { current, earlier })
    }

    fn reaches_one_of(&mut self, tip: Oid, commits: &HashSet<Oid>) -> Result<bool> {
        if commits.is_empty() {
            return Ok(false);
        }
        Ok(!self.unlanded(tip)?.is_disjoint(commits))
    }

    /// Empty for a branch that is only on remotes: a remote-tracking reflog cannot tell a rebase
    /// from a reset.
    fn branch_reflog(&mut self, name: &str) -> Result<Rc<BranchReflog>> {
        if let Some(known) = self.reflogs.get(name) {
            return Ok(Rc::clone(known));
        }
        let log = match self.group(name).and_then(|group| group.local) {
            Some(tip) => self.read_reflog(name, tip)?,
            None => BranchReflog::default(),
        };
        let log = Rc::new(log);
        self.reflogs.insert(name.to_string(), Rc::clone(&log));
        Ok(log)
    }

    fn read_reflog(&mut self, name: &str, tip: Oid) -> Result<BranchReflog> {
        let entries = reflog::entries(self.repo, &format!("{HEADS}{name}"))?;
        let mut log = BranchReflog {
            created_from: self.creation(name, &entries)?,
            ..BranchReflog::default()
        };
        // Newest first. What is older than a copy happened to the other branch.
        for entry in entries.iter().take_while(|entry| !entry.copied()) {
            let moved = !entry.old.is_zero() && entry.old != entry.new;
            // Commits that are gone from disk are reached by no ref.
            if !moved || self.repo.history().find_commit(entry.old).is_err() {
                continue;
            }
            // Nothing was taken away by a move forward.
            if self.contains(entry.new, entry.old)? {
                continue;
            }
            if entry.amended() || (entry.rebase_moved() && self.carried_over(entry)?) {
                log.replaced.push(Replaced {
                    old: entry.old,
                    new: entry.new,
                });
            } else {
                let dropped = self
                    .branches
                    .walk_unlanded(self.repo, entry.old, Some(tip))?;
                log.taken_off.extend(dropped);
            }
        }
        Ok(log)
    }

    /// Whether a rebase replaced commits, and did not only move the branch elsewhere: one of the
    /// new commits has the author and the author date of one that was left behind.
    fn carried_over(&mut self, entry: &Entry) -> Result<bool> {
        let (old, new) = (self.unlanded(entry.old)?, self.unlanded(entry.new)?);
        let author = |commit: &Oid| -> Result<(Vec<u8>, i64)> {
            let commit = self.repo.history().find_commit(*commit)?;
            let author = commit.author();
            Ok((author.email_bytes().to_vec(), author.when().seconds()))
        };
        let left: HashSet<_> = old.difference(&new).map(author).collect::<Result<_>>()?;
        for commit in new.difference(&old) {
            if left.contains(&author(commit)?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The name of the branch that R was created from.
    pub(super) fn created_from(&mut self, subject: &Subject) -> Result<Option<String>> {
        match subject.name.as_deref().filter(|_| subject.local) {
            Some(name) => self.created_from_of(name),
            None => Ok(None),
        }
    }

    /// The name of the branch that the local branch `name` was created from.
    pub(super) fn created_from_of(&mut self, name: &str) -> Result<Option<String>> {
        Ok(self.branch_reflog(name)?.created_from.clone())
    }

    fn creation(&self, name: &str, entries: &[Entry]) -> Result<Option<String>> {
        let mut first_name = name;
        for entry in entries {
            // Pointed elsewhere since: where it started says nothing any more.
            if entry.reset_to() {
                return Ok(None);
            }
            if let Some((from, _)) = between(&entry.message, "Branch: copied ") {
                return Ok(Some(self.branch_name(from)));
            }
            if let Some((from, _)) = between(&entry.message, "Branch: renamed ") {
                first_name = from.strip_prefix(HEADS).unwrap_or(from);
            }
        }
        let Some(created) = entries.last() else {
            return Ok(None);
        };
        Ok(match created.created_from() {
            Some("HEAD") => self
                .switched_from(first_name, created)?
                .map(|from| self.branch_name(&from)),
            Some(from) => Some(self.branch_name(from)),
            None => None,
        })
    }

    /// What `HEAD` left when the branch was created, from the reflog of `HEAD` of the worktree
    /// that did it.
    fn switched_from(&self, name: &str, created: &Entry) -> Result<Option<String>> {
        let ending = format!(" to {name}");
        for worktree in self.worktrees()? {
            let log = worktree.reflog("HEAD")?;
            // `switch -c` writes both at once and stays at its commit. The oldest such entry: a
            // later switch to the branch, within the same second, is another one.
            let mut switched = log.iter().filter_map(|entry| {
                let created_now = entry.id_old() == created.new
                    && entry.id_new() == created.new
                    && entry.committer().when().seconds() == created.time;
                let message = String::from_utf8_lossy(entry.message_bytes()?);
                let from = message
                    .strip_prefix("checkout: moving from ")?
                    .strip_suffix(&ending)?;
                created_now.then(|| from.to_string())
            });
            if let Some(from) = switched.next_back() {
                return Ok(Some(from));
            }
        }
        Ok(None)
    }

    /// The main worktree and the linked ones: each has a reflog of `HEAD` of its own.
    fn worktrees(&self) -> Result<Vec<git2::Repository>> {
        let here = self.repo.history();
        let mut worktrees = vec![git2::Repository::open(here.commondir())?];
        for worktree in here.worktrees()?.iter_bytes() {
            let Ok(worktree) = std::str::from_utf8(worktree) else {
                continue;
            };
            let folder = here.commondir().join("worktrees").join(worktree);
            worktrees.push(git2::Repository::open(folder)?);
        }
        Ok(worktrees)
    }

    /// The branch name in what a reflog calls a start: `feat`, `origin/feat` or a full ref. What
    /// is no branch stays as it is, and matches none.
    fn branch_name(&self, written: &str) -> String {
        let short = written.strip_prefix(HEADS).unwrap_or(written);
        if self.local_branch(short).is_some() {
            return short.to_string();
        }
        let remote = self.remote_branches.iter().find(|branch| {
            let refname = super::remote_refname(branch);
            refname == written || super::short_name(&refname) == written
        });
        remote.map_or_else(|| short.to_string(), |branch| branch.name.clone())
    }
}

/// The two names in `<prefix><one> to <other>`. A branch name has no space.
fn between<'m>(message: &'m str, prefix: &str) -> Option<(&'m str, &'m str)> {
    message.strip_prefix(prefix)?.split_once(" to ")
}
