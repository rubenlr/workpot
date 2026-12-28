//! What the reflogs add. Rewritten parent: a parent that was rebased or amended may share nothing
//! any more, so its earlier tips count too, but only those that an amend or a rebase replaced. A
//! tip that was left by `git reset` or `git branch -f` does not: that is how people move commits
//! to another branch, and treating them as commits of the parent would drop them.
//!
//! Created from: what the reflog of the branch, or that of `HEAD`, says it was started from. And
//! for rule 4, what was merged into the branch.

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
    pub(super) created: Option<Created>,
    /// The branch that `git branch -c` made this one from.
    pub(super) copied_from: Option<String>,
    /// The names that the branch had before.
    pub(super) renamed_from: Vec<String>,
    /// A commit was made on the branch.
    committed: bool,
    /// Merge commits that a merge or a pull made here.
    pub(super) made_merges: HashSet<Oid>,
    /// The entry of each of them that names what was merged.
    pub(super) merges: Vec<(Oid, String)>,
    pub(super) forwards: Vec<Forward>,
    /// Commits that were made on the branch itself.
    pub(super) made: HashSet<Oid>,
    /// Where a rebase or a reset put the branch.
    pub(super) put_on: Vec<Oid>,
}

/// Where the branch started.
#[derive(Debug)]
pub(super) struct Created {
    /// As git wrote it.
    pub(super) from: String,
    pub(super) at: Oid,
    /// When, in seconds since 1970.
    pub(super) time: i64,
}

/// A merge or a pull that only moved the branch forward.
#[derive(Debug)]
pub(super) struct Forward {
    pub(super) old: Oid,
    pub(super) new: Oid,
    pub(super) message: String,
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

impl Tips {
    /// The current ones, then the earlier ones.
    pub(super) fn all(&self) -> impl Iterator<Item = Oid> {
        self.current.iter().chain(&self.earlier).copied()
    }
}

impl BranchReflog {
    pub(super) fn created_from(&self, name: &str) -> bool {
        self.created
            .as_ref()
            .is_some_and(|created| without_heads(&created.from) == name)
    }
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

    /// Whether a commit was made on R. Without a reflog that cannot be told, so it was.
    pub(super) fn committed(&mut self, subject: &Subject) -> Result<bool> {
        match subject.local_name() {
            Some(name) => Ok(self.branch_reflog(name)?.committed),
            None => Ok(true),
        }
    }

    /// Empty for a branch that is only on remotes: a remote-tracking reflog cannot tell a rebase
    /// from a reset.
    pub(super) fn branch_reflog(&mut self, name: &str) -> Result<Rc<BranchReflog>> {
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
        let mut log = BranchReflog::default();
        self.creation(name, &entries, &mut log)?;
        for entry in &entries {
            if entry.made_commit() {
                log.committed = true;
                log.made.insert(entry.new);
            }
            log.put_on.extend(put_on(entry));
            merge_of(entry, &mut log);
        }
        self.rewrites(&entries, tip, &mut log)?;
        Ok(log)
    }

    /// Rewritten parent: what an amend or a rebase replaced, and what was taken off the branch.
    fn rewrites(&mut self, entries: &[Entry], tip: Oid, log: &mut BranchReflog) -> Result<()> {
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
            if entry.amended() || (entry.rebase_moved() && self.rebased_away(entry)?) {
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
        Ok(())
    }

    /// Whether a rebase replaced commits, and did not only move the branch elsewhere: it carried
    /// one over, or what it left behind had landed, which a rebase drops.
    fn rebased_away(&mut self, entry: &Entry) -> Result<bool> {
        Ok(self.carried_over(entry)? || self.has_landed(entry.old)?)
    }

    /// Whether one of the new commits has the author and the author date of one that was left
    /// behind.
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

    /// Where the branch started. A copy and a renamed branch keep the reflog, and so the start,
    /// of the branch they were.
    fn creation(&self, name: &str, entries: &[Entry], log: &mut BranchReflog) -> Result<()> {
        let mut first_name = name;
        for entry in entries {
            // Pointed elsewhere since: where it started says nothing any more.
            if entry.reset_to() {
                return Ok(());
            }
            if let Some((from, _)) = between(&entry.message, "Branch: copied ") {
                first_name = without_heads(from);
                log.copied_from
                    .get_or_insert_with(|| first_name.to_string());
            }
            if let Some((from, _)) = between(&entry.message, "Branch: renamed ") {
                first_name = without_heads(from);
                log.renamed_from.push(first_name.to_string());
            }
        }
        let Some(created) = entries.last() else {
            return Ok(());
        };
        let from = match created.created_from() {
            Some("HEAD") => self.switched_from(first_name, created)?,
            from => from.map(str::to_string),
        };
        log.created = from.map(|from| Created {
            from,
            at: created.new,
            time: created.time,
        });
        Ok(())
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
}

/// `refs/heads/feat` as `feat`. Anything else stays as it is.
fn without_heads(written: &str) -> &str {
    written.strip_prefix(HEADS).unwrap_or(written)
}

/// The commit that the entry put the branch on: `rebase (finish): <ref> onto <commit>`, or
/// where a `reset` moved it.
fn put_on(entry: &Entry) -> Option<Oid> {
    if entry.message.starts_with("reset: moving to ") {
        return Some(entry.new);
    }
    if !entry.rebase_moved() {
        return None;
    }
    let (_, onto) = entry.message.rsplit_once(" onto ")?;
    Oid::from_str(onto).ok()
}

/// What the entry says was merged: `merge x: ...`, `pull origin x: ...`.
fn merge_of(entry: &Entry, log: &mut BranchReflog) {
    let Some((action, result)) = entry.message.split_once(": ") else {
        return;
    };
    let command = action.split(' ').next().unwrap_or_default();
    // A merge that stopped for a conflict is made by the commit that ends it.
    if action == "commit (merge)" {
        log.made_merges.insert(entry.new);
    } else if matches!(command, "merge" | "pull") {
        if result.starts_with("Merge made by") {
            log.made_merges.insert(entry.new);
            log.merges.push((entry.new, entry.message.clone()));
        } else if result == "Fast-forward" {
            log.forwards.push(Forward {
                old: entry.old,
                new: entry.new,
                message: entry.message.clone(),
            });
        }
    }
}

/// The two names in `<prefix><one> to <other>`. A branch name has no space.
fn between<'m>(message: &'m str, prefix: &str) -> Option<(&'m str, &'m str)> {
    message.strip_prefix(prefix)?.split_once(" to ")
}
