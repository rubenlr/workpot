//! The worktrees of a repository, as `git worktree list` prints them.

use crate::repo::Repo;
use crate::{Oid, Result};
use std::path::PathBuf;

/// What `git worktree list` says of one worktree.
#[derive(Debug, Default)]
pub(super) struct Worktree {
    pub(super) path: PathBuf,
    pub(super) head: Option<Oid>,
    /// The full name. `None` for a detached `HEAD`, also during a rebase or a bisect.
    pub(super) branch: Option<String>,
    pub(super) bare: bool,
    pub(super) prunable: bool,
}

pub(super) fn list(repo: &Repo) -> Result<Vec<Worktree>> {
    let printed = repo.read(&["worktree", "list", "--porcelain", "-z"])?;
    Ok(parse(&printed))
}

/// `git worktree list --porcelain -z`: each line ends with NUL, and an empty one ends a worktree.
fn parse(printed: &[u8]) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = Vec::new();
    for line in printed.split(|byte| *byte == 0) {
        let line = String::from_utf8_lossy(line);
        let (key, value) = line.split_once(' ').unwrap_or((&line, ""));
        if key == "worktree" {
            worktrees.push(Worktree {
                path: PathBuf::from(value),
                ..Worktree::default()
            });
            continue;
        }
        let Some(worktree) = worktrees.last_mut() else {
            continue;
        };
        match key {
            // All zeros for a branch without commits.
            "HEAD" => worktree.head = Oid::from_str(value).ok().filter(|head| !head.is_zero()),
            "branch" => worktree.branch = Some(value.to_string()),
            "bare" => worktree.bare = true,
            "prunable" => worktree.prunable = true,
            _ => {}
        }
    }
    worktrees
}
