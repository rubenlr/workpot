//! The way back to the commit that the branch started at. Nothing that is not committed is
//! overwritten on the way: where that cannot be done, the branch is left as it is, and it is said.

use super::checks::{KEEP_SUBMODULES, changed, first_in_the_way, git_at_top, paths};
use super::own;
use super::replay::{produced, same};
use crate::Result;
use crate::reflog::UNDONE;
use crate::refs::HEADS;
use crate::repo::{Repo, stdout_of};
use git2::Oid;
use std::collections::HashSet;
use std::os::unix::ffi::OsStringExt;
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

/// A merge or a rebase that git was run for.
#[derive(Clone, Copy)]
pub(super) struct Tried<'a> {
    /// What was merged, or what was rebased onto.
    pub(super) commit: Oid,
    /// The tree that the merge would make.
    pub(super) tree: Oid,
    /// The commits that the rebase was given.
    pub(super) replay: Option<&'a [Oid]>,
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
    pub(super) fn back(&self, at: Oid, tried: Option<Tried<'_>>) -> Restored {
        match self.try_back(at, tried) {
            Ok(restored) => restored,
            Err(e) => Restored::Left { why: e.to_string() },
        }
    }

    fn try_back(&self, mut at: Oid, tried: Option<Tried<'_>>) -> Result<Restored> {
        if let Some(tried) = tried
            && let Some(replay) = tried.replay
            && self.repo.git_dir().join(REBASE).exists()
        {
            if !self.ended(at, tried.commit)? {
                return self.leave_rebase(at, tried.commit, replay);
            }
            // Git was stopped after it moved the branch: only what it noted is left.
            self.quit_rebase()?;
        }
        // What something else did is not taken back: it can be commits of the user or of a hook.
        let elsewhere = || left("something else moved HEAD while it was caught up");
        if super::current_branch(self.repo)?.as_deref() != Some(self.branch) {
            return Ok(elsewhere());
        }
        let head = self.repo.history().refname_to_id("HEAD")?;
        if head != at {
            // Git can end with an error after the merge is made: Ctrl-C in `post-merge`.
            match tried {
                Some(Tried {
                    commit,
                    replay: Some(_),
                    ..
                }) if produced(self.repo, self.branch, at, head, commit)? => at = head,
                Some(Tried {
                    commit,
                    replay: None,
                    ..
                }) if is_result(self.repo, head, at, commit)? => at = head,
                _ => return Ok(elsewhere()),
            }
        }
        // A rebase that ended has nothing half done in the index.
        let simulated = tried.filter(|t| t.replay.is_none()).map(|tried| tried.tree);
        if let Some(why) = self.leave_merge(at, simulated)? {
            return Ok(left(&why));
        }
        self.end_at_start(at)
    }

    /// The end of both ways, when nothing is half done and the branch is at `at`.
    fn end_at_start(&self, at: Oid) -> Result<Restored> {
        if at != self.start
            && let Some(why) = self.move_back(at)?
        {
            return Ok(left(&why));
        }
        Ok(Restored::AtStart {
            changed: changed(self.repo)?,
        })
    }

    fn quit_rebase(&self) -> Result<()> {
        stdout_of(git_at_top(self.repo).args(["rebase", "--quit"]))?;
        Ok(())
    }

    /// Whether the rebase from `at` onto `onto` moved the branch and put `HEAD` on it.
    fn ended(&self, at: Oid, onto: Oid) -> Result<bool> {
        if super::current_branch(self.repo)?.as_deref() != Some(self.branch) {
            return Ok(false);
        }
        let head = self.repo.history().refname_to_id("HEAD")?;
        produced(self.repo, self.branch, at, head, onto)
    }

    /// A rebase that stopped. `git rebase --abort` would reset the work tree hard, over what
    /// something else changed meanwhile, so the way is the same as for a merge: take out what the
    /// rebase staged, check `at` out as a checkout does, put `HEAD` on the branch again, which
    /// the rebase has not moved, and forget the rebase.
    fn leave_rebase(&self, at: Oid, onto: Oid, replay: &[Oid]) -> Result<Restored> {
        let refname = format!("{HEADS}{}", self.branch);
        let says = |file: &str, wanted: &str| {
            std::fs::read_to_string(self.repo.git_dir().join(REBASE).join(file))
                .is_ok_and(|text| text.trim_end() == wanted)
        };
        let ours = says("orig-head", &at.to_string())
            && says("head-name", &refname)
            && says("onto", &onto.to_string())
            && self.repo.history().refname_to_id(&refname)? == at;
        if !ours {
            return Ok(left(
                "the rebase in progress is not the one of this run, or something else moved the branch",
            ));
        }
        if let Some(why) = self.leave_detached(at, onto, replay)? {
            // `--abort` resets hard: what is here and in no commit of the branch is lost by it.
            return Ok(left(&format!(
                "{why}; the rebase is still in progress; `git rebase --abort` ends it and resets the index and the files, so first move what you want to keep out of its way"
            )));
        }
        self.quit_rebase()?;
        self.end_at_start(at)
    }

    /// Put `HEAD`, the index and the work tree on the branch at `at` again, or say why not.
    fn leave_detached(&self, at: Oid, onto: Oid, replay: &[Oid]) -> Result<Option<String>> {
        let at_tree = self.repo.history().find_commit(at)?.tree_id();
        // Git was stopped before it left the branch.
        if let Some(branch) = super::current_branch(self.repo)? {
            let whole = branch == self.branch && self.index_tree()? == at_tree;
            return Ok((!whole).then(|| SOMETHING_ELSE.to_string()));
        }
        let head = self.repo.history().refname_to_id("HEAD")?;
        if head != at && !self.replayed_so_far(head, onto, replay)? {
            return Ok(Some(
                "something else committed during the rebase".to_string(),
            ));
        }
        if self.staged_by_others(at, head, onto, replay)? {
            return Ok(Some(SOMETHING_ELSE.to_string()));
        }
        // Takes the conflicts and what is staged out, and keeps what is not staged, or refuses.
        let mut reset = git_at_top(self.repo);
        reset
            .args(KEEP_SUBMODULES)
            .args(["reset", "--quiet", "--merge"]);
        stdout_of(&mut reset)?;
        if let Some(why) = self.blocked(at)? {
            return Ok(Some(why));
        }
        self.refresh()?;
        self.check_out(head, at)?;
        stdout_of(self.repo.git().args([
            "symbolic-ref",
            "-m",
            UNDONE,
            "HEAD",
            &format!("{HEADS}{}", self.branch),
        ]))?;
        Ok(None)
    }

    /// Whether `head` is `onto` with copies of commits of `replay` on it, and nothing else.
    fn replayed_so_far(&self, head: Oid, onto: Oid, replay: &[Oid]) -> Result<bool> {
        if !self.repo.contains(head, onto)? {
            return Ok(false);
        }
        for copy in own::walk(self.repo, head, &[onto])? {
            let mut found = false;
            for &old in replay {
                found |= same(self.repo, old, copy)?;
            }
            if !found {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Whether the index holds a change to a file that neither a replayed commit nor the new base
    /// touched.
    fn staged_by_others(&self, at: Oid, head: Oid, onto: Oid, replay: &[Oid]) -> Result<bool> {
        let staged = self.staged_since(head)?;
        if staged.is_empty() {
            return Ok(false);
        }
        let history = self.repo.history();
        let mut changes = vec![(history.merge_base(at, onto)?, onto)];
        for &commit in replay {
            changes.push((history.find_commit(commit)?.parent_id(0)?, commit));
        }
        let mut touched = HashSet::new();
        for (old, new) in changes {
            touched.extend(self.changed_between(old, new)?);
        }
        Ok(staged.iter().any(|path| !touched.contains(path)))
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
        let staged = self.staged_since(merged)?;
        if staged.is_empty() {
            return Ok(false);
        }
        let touched: HashSet<PathBuf> = self.changed_between(at, merged)?.into_iter().collect();
        Ok(staged.iter().any(|path| !touched.contains(path)))
    }

    /// The files whose entry in the index is not the one of `from`, a commit or a tree. Without
    /// the unmerged ones: those are what a conflict leaves.
    fn staged_since(&self, from: Oid) -> Result<Vec<PathBuf>> {
        let mut command = git_at_top(self.repo);
        command.args([
            "diff-index",
            "--cached",
            "-z",
            "--no-renames",
            "--name-only",
            "--diff-filter=u",
            &from.to_string(),
        ]);
        Ok(paths(&stdout_of(&mut command)?))
    }

    /// The files that differ between two commits or trees.
    fn changed_between(&self, old: Oid, new: Oid) -> Result<Vec<PathBuf>> {
        let mut command = git_at_top(self.repo);
        command.args(["diff-tree", "-r", "-z", "--no-renames", "--name-only"]);
        command.args([&old.to_string(), &new.to_string()]);
        Ok(paths(&stdout_of(&mut command)?))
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
        self.remove_copies(to, &coming)?;
        first_in_the_way(self.repo, &coming)
    }

    /// A checkout that failed leaves files that it wrote and git does not track. One that holds
    /// byte for byte what `to` has there is removed, as the checkout of `to` writes it again.
    fn remove_copies(&self, to: Oid, coming: &[PathBuf]) -> Result<()> {
        let Some(top) = self.repo.work_tree() else {
            return Ok(());
        };
        let history = self.repo.history();
        let tree = history.find_commit(to)?.tree()?;
        for path in coming {
            // Through a link to a folder, the file would be one somewhere else.
            let inside = path
                .ancestors()
                .skip(1)
                .filter(|folder| !folder.as_os_str().is_empty())
                .all(|folder| {
                    top.join(folder)
                        .symlink_metadata()
                        .is_ok_and(|found| found.is_dir())
                });
            let file = top.join(path);
            let Ok(found) = file.symlink_metadata() else {
                continue;
            };
            let entry = tree.get_path(path)?;
            let content = if found.is_file() && entry.filemode() & 0o170_000 == 0o100_000 {
                std::fs::read(&file)?
            } else if found.is_symlink() && entry.filemode() == 0o120_000 {
                std::fs::read_link(&file)?.into_os_string().into_vec()
            } else {
                continue;
            };
            if inside && history.find_blob(entry.id())?.content() == content {
                std::fs::remove_file(&file)?;
            }
        }
        Ok(())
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

/// What the git directory holds while the rebase of this module is not finished.
const REBASE: &str = "rebase-merge";

const SOMETHING_ELSE: &str = "the index holds changes of something else";

fn left(why: &str) -> Restored {
    Restored::Left {
        why: why.to_string(),
    }
}
