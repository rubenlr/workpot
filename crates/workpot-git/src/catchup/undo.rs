//! The way back to the commit that the branch started at. Nothing that is not committed is
//! overwritten on the way: where that cannot be done, the branch is left as it is, and it is said.

use super::checks::{KEEP_SUBMODULES, changed, first_in_the_way, git_at_top, paths};
use crate::Result;
use crate::reflog::UNDONE;
use crate::refs::HEADS;
use crate::repo::{Repo, stdout_of};
use git2::Oid;
use std::collections::HashSet;
use std::path::PathBuf;

/// Where a failed run left the branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restored {
    /// The branch is at its start commit. `changed` are files that differ from it all the same:
    /// somebody changed them meanwhile, or git was stopped while it wrote them.
    AtStart { changed: Vec<PathBuf> },
    /// The branch could not be taken back, for this reason.
    Left { why: String },
}

/// A merge that git was run for.
#[derive(Clone, Copy)]
pub(super) struct Tried {
    /// What was merged.
    pub(super) commit: Oid,
    /// The tree that the merge would make.
    pub(super) tree: Oid,
}

/// Whether `head` is what merging `commit` at `at` leaves, with nothing on top.
pub(super) fn is_result(repo: &Repo, head: Oid, at: Oid, commit: Oid) -> Result<bool> {
    if head == commit {
        return Ok(true);
    }
    let found = repo.history().find_commit(head)?;
    Ok(found.parent_ids().eq([at, commit]))
}

pub(super) struct Way<'r> {
    pub(super) repo: &'r Repo,
    pub(super) branch: &'r str,
    pub(super) start: Oid,
}

impl Way<'_> {
    /// Back to the start. `at` is the commit that the last step left the branch at, and `tried`
    /// the step that failed, when git was run for it.
    pub(super) fn back(&self, at: Oid, tried: Option<Tried>) -> Restored {
        match self.try_back(at, tried) {
            Ok(restored) => restored,
            Err(e) => Restored::Left { why: e.to_string() },
        }
    }

    fn try_back(&self, mut at: Oid, tried: Option<Tried>) -> Result<Restored> {
        // What something else did is not taken back: it can be commits of the user or of a hook.
        let elsewhere = || left("something else moved HEAD while it was caught up");
        if super::current_branch(self.repo)?.as_deref() != Some(self.branch) {
            return Ok(elsewhere());
        }
        let head = self.repo.history().refname_to_id("HEAD")?;
        if head != at {
            // Git can end with an error after the merge is made: Ctrl-C in `post-merge`.
            match tried {
                Some(tried) if is_result(self.repo, head, at, tried.commit)? => at = head,
                _ => return Ok(elsewhere()),
            }
        }
        let simulated = tried.map(|tried| tried.tree);
        if let Some(why) = self.leave_merge(at, simulated)? {
            return Ok(left(&why));
        }
        if at != self.start
            && let Some(why) = self.move_back(at)?
        {
            return Ok(left(&why));
        }
        Ok(Restored::AtStart {
            changed: changed(self.repo)?,
        })
    }

    /// Take the index and the work tree back to `at`, after a merge that did not end.
    fn leave_merge(&self, at: Oid, simulated: Option<Oid>) -> Result<Option<String>> {
        let merging = self.repo.git_dir().join("MERGE_HEAD").exists();
        let tree = self.repo.history().find_commit(at)?.tree_id();
        if merging {
            // `git reset --merge` drops what is staged: that must be the merge's own.
            if let Some(tree) = simulated
                && self.staged_besides(at, tree)?
            {
                return Ok(Some(SOMETHING_ELSE.to_string()));
            }
        } else {
            let index = self.index_tree()?;
            if index == tree {
                return Ok(None);
            }
            // Only what the merge itself staged is taken out again.
            if Some(index) != simulated {
                return Ok(Some(SOMETHING_ELSE.to_string()));
            }
        }
        if let Some(why) = self.blocked(at)? {
            return Ok(Some(why));
        }
        let mut command = git_at_top(self.repo);
        command.args(KEEP_SUBMODULES);
        if merging {
            // Keeps what is not staged, or refuses.
            command.args(["reset", "--quiet", "--merge"]);
        } else {
            self.refresh()?;
            let from = self.index_tree()?;
            command.args(["read-tree", "-m", "-u", &from.to_string(), &at.to_string()]);
        }
        stdout_of(&mut command)?;
        Ok(None)
    }

    /// Whether the index holds a change to a file that merging into `at`, which would make the
    /// tree `merged`, does not touch. What a merge driver makes differs only in files it touches.
    fn staged_besides(&self, at: Oid, merged: Oid) -> Result<bool> {
        let merged = merged.to_string();
        let mut staged = git_at_top(self.repo);
        // Without the unmerged files: those are what a conflict leaves.
        staged.args([
            "diff-index",
            "--cached",
            "-z",
            "--no-renames",
            "--name-only",
            "--diff-filter=u",
            &merged,
        ]);
        let staged = paths(&stdout_of(&mut staged)?);
        if staged.is_empty() {
            return Ok(false);
        }
        let mut touched = git_at_top(self.repo);
        touched.args(["diff-tree", "-r", "-z", "--no-renames", "--name-only"]);
        touched.args([&at.to_string(), &merged]);
        let touched: HashSet<PathBuf> = paths(&stdout_of(&mut touched)?).into_iter().collect();
        Ok(staged.iter().any(|path| !touched.contains(path)))
    }

    /// From `at` to the start: the work tree first, as a checkout does it, then the branch, only
    /// if it is still where it was.
    fn move_back(&self, at: Oid) -> Result<Option<String>> {
        if let Some(why) = self.blocked(self.start)? {
            return Ok(Some(why));
        }
        self.refresh()?;
        self.check_out(at, self.start)?;
        let moved = stdout_of(self.repo.git().args([
            "update-ref",
            "-m",
            UNDONE,
            &format!("{HEADS}{}", self.branch),
            &self.start.to_string(),
            &at.to_string(),
        ]));
        if let Err(e) = moved {
            self.check_out(self.start, at)?;
            return Ok(Some(e.to_string()));
        }
        Ok(None)
    }

    /// Two-way, so that changes of the user stay, and a file that would be lost stops it.
    fn check_out(&self, from: Oid, to: Oid) -> Result<()> {
        let mut command = git_at_top(self.repo);
        command
            .args(KEEP_SUBMODULES)
            .args(["read-tree", "-m", "-u"])
            .args([from.to_string(), to.to_string()]);
        stdout_of(&mut command)?;
        Ok(())
    }

    /// Git overwrites an ignored file without a word, so that is looked at here.
    fn blocked(&self, to: Oid) -> Result<Option<String>> {
        let mut command = git_at_top(self.repo);
        command.args([
            "diff-index",
            "--cached",
            "-z",
            "--no-renames",
            "--name-only",
            "--diff-filter=D",
            &to.to_string(),
        ]);
        let coming = paths(&stdout_of(&mut command)?);
        first_in_the_way(self.repo, &coming)
    }

    fn refresh(&self) -> Result<()> {
        let mut command = git_at_top(self.repo);
        command.args(["update-index", "-q", "--refresh"]);
        // Fails for files that are changed, which is not an error here.
        let status = command.output()?.status;
        log::debug!("git update-index: {status}");
        Ok(())
    }

    fn index_tree(&self) -> Result<Oid> {
        let printed = stdout_of(git_at_top(self.repo).arg("write-tree"))?;
        Ok(Oid::from_str(String::from_utf8_lossy(&printed).trim())?)
    }
}

const SOMETHING_ELSE: &str = "the index holds changes of something else";

fn left(why: &str) -> Restored {
    Restored::Left {
        why: why.to_string(),
    }
}
