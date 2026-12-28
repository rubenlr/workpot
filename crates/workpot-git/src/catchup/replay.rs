//! The rebase of one step, and the proof that nothing got lost in it: what git made is compared
//! commit by commit with what was to be replayed.

use super::checks::{KEEP_SUBMODULES, git_at_top, paths};
use super::own;
use crate::repo::{Repo, stdout_of};
use crate::sandbox::Sandbox;
use crate::{Oid, Result};
use std::path::PathBuf;
use std::process::Command;

/// What a rebase step replays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    /// Git replays what follows this commit.
    pub fork: Oid,
    /// The commits that git replays, oldest first.
    pub commits: Vec<Oid>,
}

/// Every setting that could change what is replayed, or what it gives.
const SETTINGS: [&str; 7] = [
    "core.commentChar=#",
    "commit.cleanup=verbatim",
    "rerere.enabled=false",
    "merge.renames=true",
    "merge.directoryRenames=conflict",
    "merge.renormalize=false",
    "rebase.instructionFormat=%s",
];

const OPTIONS: [&str; 12] = [
    "--merge",
    "--strategy=ort",
    "--empty=drop",
    "--keep-empty",
    "--reapply-cherry-picks",
    "--no-update-refs",
    "--no-fork-point",
    "--no-autosquash",
    "--no-autostash",
    "--no-rebase-merges",
    "--no-stat",
    "--onto",
];

/// Add `git rebase --onto <onto> <fork>` to `git`.
pub(super) fn command(mut git: Command, onto: Oid, fork: Oid) -> Command {
    for setting in SETTINGS {
        git.args(["-c", setting]);
    }
    git.args(KEEP_SUBMODULES)
        .arg("rebase")
        .args(OPTIONS)
        .args([onto.to_string(), fork.to_string()])
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        // It would change what the reflog calls this.
        .env_remove("GIT_REFLOG_ACTION");
    git
}

/// The files that have conflicts.
pub(super) fn conflicted(repo: &Repo) -> Result<Vec<PathBuf>> {
    let mut command = git_at_top(repo);
    command.args([
        "diff",
        "-z",
        "--name-only",
        "--diff-filter=U",
        "--no-renames",
    ]);
    Ok(paths(&stdout_of(&mut command)?))
}

/// Whether the branch is at `head` because a rebase of it from `at` onto `onto` ended there, and
/// nothing came after.
pub(super) fn produced(repo: &Repo, branch: &str, at: Oid, head: Oid, onto: Oid) -> Result<bool> {
    Ok(own::log(repo, branch)?.first().is_some_and(|entry| {
        entry.old == at && entry.new == head && own::rebased_onto(entry) == Some(onto)
    }))
}

/// What a rebase made of the commits that it was given.
#[derive(Debug, Default)]
pub(super) struct Replayed {
    /// The new base has exactly the same change, so git dropped them.
    pub(super) emptied: Vec<Oid>,
    /// Are in the result, as commits of their own.
    pub(super) copied: Vec<Oid>,
}

/// Why the result of a rebase is not taken.
pub(super) enum Wrong {
    /// This commit is not in the result as it should be.
    Commit(Oid),
    /// The result has commits that are none of those.
    More,
}

/// Whether the commit `new` has the author and the message of `old`.
pub(super) fn same(repo: &Repo, old: Oid, new: Oid) -> Result<bool> {
    let old = repo.history().find_commit(old)?;
    let new = repo.history().find_commit(new)?;
    let (a, b) = (old.author(), new.author());
    Ok(a.name_bytes() == b.name_bytes()
        && a.email_bytes() == b.email_bytes()
        && a.when() == b.when()
        && old.message_raw_bytes() == new.message_raw_bytes())
}

/// Match the commits of `onto..head` with `commits`, in their order. Each one has to have the
/// author and the message of its original, and the tree that applying the original gives without
/// any config or merge driver of the user. One that has no counterpart must add nothing where it
/// would have been applied.
pub(super) fn verify(
    repo: &Repo,
    sandbox: &Sandbox,
    onto: Oid,
    head: Oid,
    commits: &[Oid],
) -> Result<std::result::Result<Replayed, Wrong>> {
    let history = repo.history();
    let new = own::walk(repo, head, &[onto])?;
    let mut matched = 0;
    let mut at = onto;
    let mut replayed = Replayed::default();
    for &old in commits {
        let commit = history.find_commit(old)?;
        let parent = commit.parent(0)?;
        let at_tree = history.find_commit(at)?.tree_id();
        let expected = sandbox.applied(at_tree, parent.id(), old)?;
        let was_empty = parent.tree_id() == commit.tree_id();
        let next = match new.get(matched) {
            Some(&next) => {
                let found = history.find_commit(next)?;
                let fits = found.parent_ids().eq([at])
                    && Some(found.tree_id()) == expected
                    && (was_empty || expected != Some(at_tree))
                    && same(repo, old, next)?;
                fits.then_some(next)
            }
            None => None,
        };
        if let Some(next) = next {
            at = next;
            matched += 1;
            replayed.copied.push(old);
        } else if expected == Some(at_tree) && !was_empty {
            replayed.emptied.push(old);
        } else {
            return Ok(Err(Wrong::Commit(old)));
        }
    }
    if at != head || matched != new.len() {
        return Ok(Err(Wrong::More));
    }
    Ok(Ok(replayed))
}
