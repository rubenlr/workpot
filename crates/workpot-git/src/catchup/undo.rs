//! The way back to the commit that the branch started at. Nothing that is not committed is
//! overwritten on the way: where that cannot be done, the branch is left as it is, and it is said.

use super::checks::{at_top, changed, in_the_way, paths};
use crate::Result;
use crate::reflog::UNDONE;
use crate::refs::HEADS;
use crate::repo::{Repo, stdout_of};
use git2::Oid;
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

pub(super) struct Way<'r> {
    pub(super) repo: &'r Repo,
    pub(super) branch: &'r str,
    pub(super) start: Oid,
}

impl Way<'_> {
    /// Back to the start. `at` is the commit that the last step left the branch at, and
    /// `simulated` the tree that the step that failed would have made.
    pub(super) fn back(&self, at: Oid, simulated: Option<Oid>) -> Restored {
        match self.try_back(at, simulated) {
            Ok(restored) => restored,
            Err(e) => Restored::Left { why: e.to_string() },
        }
    }

    fn try_back(&self, at: Oid, simulated: Option<Oid>) -> Result<Restored> {
        // What something else did is not taken back: it can be commits of the user or of a hook.
        if super::current_branch(self.repo)?.as_deref() != Some(self.branch)
            || self.repo.history().refname_to_id("HEAD")? != at
        {
            return Ok(left("something else moved HEAD while it was caught up"));
        }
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
        if !merging {
            let index = self.index_tree()?;
            if index == tree {
                return Ok(None);
            }
            // Only what the merge itself staged is taken out again.
            if Some(index) != simulated {
                return Ok(Some(
                    "the index holds changes of something else".to_string(),
                ));
            }
        }
        if let Some(why) = self.blocked(at)? {
            return Ok(Some(why));
        }
        let mut command = at_top(self.repo, self.repo.git());
        command.args(["-c", "submodule.recurse=false"]);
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
        let mut command = at_top(self.repo, self.repo.git());
        command
            .args(["-c", "submodule.recurse=false", "read-tree", "-m", "-u"])
            .args([from.to_string(), to.to_string()]);
        stdout_of(&mut command)?;
        Ok(())
    }

    /// Git overwrites an ignored file without a word, so that is looked at here.
    fn blocked(&self, to: Oid) -> Result<Option<String>> {
        let mut command = at_top(self.repo, self.repo.git());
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
        Ok(in_the_way(self.repo, &coming)?.first().map(|path| {
            let path = crate::unattended::printable_line(&path.to_string_lossy());
            format!("{path} is in the way")
        }))
    }

    fn refresh(&self) -> Result<()> {
        let mut command = at_top(self.repo, self.repo.git());
        command.args(["update-index", "-q", "--refresh"]);
        // Fails for files that are changed, which is not an error here.
        let status = command.output()?.status;
        log::debug!("git update-index: {status}");
        Ok(())
    }

    fn index_tree(&self) -> Result<Oid> {
        let printed = stdout_of(at_top(self.repo, self.repo.git()).arg("write-tree"))?;
        Ok(Oid::from_str(String::from_utf8_lossy(&printed).trim())?)
    }
}

fn left(why: &str) -> Restored {
    Restored::Left {
        why: why.to_string(),
    }
}
