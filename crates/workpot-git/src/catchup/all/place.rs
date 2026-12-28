//! Where a branch is worked on: the current worktree, the one that has it checked out, or a
//! temporary one, if that one would do.

use super::super::plan::{Plan, Skip};
use super::super::{checks, current_branch};
use crate::repo::Repo;
use crate::worktree::{self, Temporary};
use crate::{Oid, Result};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

/// Where a branch is worked on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// The current branch, in the worktree that the run was started in.
    Current,
    /// The worktree that has it checked out, which stays.
    Worktree(PathBuf),
    /// One that is made for it and removed again.
    Temporary,
}

/// The place of the branch `name`, or why it cannot be worked on. A dry run takes a worktree
/// that a run would remove first as gone.
pub(super) fn find(
    repo: &Repo,
    name: &str,
    dry_run: bool,
) -> Result<std::result::Result<Place, Skip>> {
    let top = repo.work_tree().unwrap_or(Path::new("."));
    let here = std::fs::canonicalize(top)?;
    let current = current_branch(repo)?;
    if current.as_deref() == Some(name) {
        return Ok(Ok(Place::Current));
    }
    if current.is_none()
        && let Some(operation) = checks::in_progress(repo)
        && working_on(repo.git_dir(), name)
    {
        return Ok(Err(Skip::InProgress(operation)));
    }
    let ignore_case = repo.config_flag("core.ignorecase")?;
    let full = format!("refs/heads/{name}");
    let named = |branch: &str| {
        branch == full || (ignore_case && branch.to_lowercase() == full.to_lowercase())
    };
    let mut holders = worktree::list(repo)?;
    holders.retain(|one| one.branch.as_deref().is_some_and(named));
    let Some(holder) = holders.first() else {
        return Ok(match checks::elsewhere(repo, name)? {
            Some(folder) => Err(Skip::Elsewhere(folder)),
            None => Ok(Place::Temporary),
        });
    };
    let folder = holder.path.clone();
    let at_holder = std::fs::canonicalize(&folder);
    // Another spelling of the name, or a second checkout with `--force`.
    if holders.len() > 1 || at_holder.as_ref().is_ok_and(|at| *at == here) {
        return Ok(Err(Skip::Elsewhere(folder)));
    }
    match worktree::temporary(repo, &folder)? {
        Some(Temporary::Left) if dry_run => return Ok(Ok(Place::Temporary)),
        Some(_) => return Ok(Err(Skip::Elsewhere(folder))),
        None => {}
    }
    Ok(if holder.locked {
        Err(Skip::Locked(folder))
    } else if holder.prunable || at_holder.is_err() {
        Err(Skip::Missing(folder))
    } else {
        Ok(Place::Worktree(folder))
    })
}

/// Whether what is in progress in this git directory is about the branch `name`.
fn working_on(git_dir: &Path, name: &str) -> bool {
    let full = format!("refs/heads/{name}");
    let says = |file: &str, wanted: &str| {
        std::fs::read_to_string(git_dir.join(file)).is_ok_and(|text| text.trim_end() == wanted)
    };
    says("rebase-merge/head-name", &full)
        || says("rebase-apply/head-name", &full)
        || says("BISECT_START", name)
}

/// Why a temporary worktree would not do for the branch that starts at `start`.
pub(super) fn unfit(repo: &Repo, start: Oid, plan: &Plan) -> Result<Option<Skip>> {
    let commits = std::iter::once(start).chain(plan.steps.iter().map(|step| step.commit));
    if has_submodules(repo, commits)? {
        return Ok(Some(Skip::Submodules));
    }
    Ok(hooks_left_behind(repo, start)?.map(Skip::Hooks))
}

fn has_submodules(repo: &Repo, commits: impl Iterator<Item = Oid>) -> Result<bool> {
    let history = repo.history();
    let cloned = std::fs::read_dir(history.commondir().join("modules"))
        .is_ok_and(|mut entries| entries.next().is_some());
    let listed = |top: &Path| top.join(".gitmodules").symlink_metadata().is_ok();
    if cloned || repo.work_tree().is_some_and(listed) {
        return Ok(true);
    }
    for commit in commits {
        let tree = history.find_commit(commit)?.tree()?;
        if tree.get_name(".gitmodules").is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The hooks that git runs where the work tree changes, or a push starts.
const HOOKS: [&str; 11] = [
    "pre-commit",
    "pre-merge-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-merge",
    "pre-rebase",
    "post-rewrite",
    "post-checkout",
    "pre-push",
    "post-commit",
    "reference-transaction",
];

/// A `core.hooksPath` that is relative is read from the top of each worktree. Its folder, when
/// it has a hook that a fresh checkout of `start` does not: git would run none there, without a
/// word.
fn hooks_left_behind(repo: &Repo, start: Oid) -> Result<Option<PathBuf>> {
    let set = repo.config(r"^core\.hookspath$")?;
    let Some((_, value)) = set.last() else {
        return Ok(None);
    };
    let folder = Path::new(value);
    if value.is_empty() || folder.is_absolute() || value.starts_with('~') {
        return Ok(None);
    }
    let inside: PathBuf = folder
        .components()
        .filter(|part| *part != Component::CurDir)
        .collect();
    let tree = repo.history().find_commit(start)?.tree()?;
    let mut tops: Vec<PathBuf> = repo
        .work_tree()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    // The main worktree, where hooks are installed as a rule.
    tops.extend(repo.history().commondir().parent().map(Path::to_path_buf));
    for hook in HOOKS {
        let here = tops.iter().any(|top| {
            std::fs::metadata(top.join(&inside).join(hook))
                .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
        });
        let there = tree
            .get_path(&inside.join(hook))
            .is_ok_and(|entry| entry.filemode() != 0o100_644);
        if here && !there {
            return Ok(Some(folder.to_path_buf()));
        }
    }
    Ok(None)
}
