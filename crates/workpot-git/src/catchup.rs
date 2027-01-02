//! Brings the current branch up to date: first with its own upstream, then with its top bases,
//! and then, when asked, pushes it. Each of the two merges, or rebases when asked. An
//! [`AllSession`] does so for every open branch.
//!
//! What would happen and doing it are two things. [`Session::plan`] records the start, decides
//! about every step and simulates the merges, and changes nothing in the branch, the index or the
//! work tree. [`execute`] does what a [`Plan`] says. A dry run is a plan that is not executed.
//!
//! Losing work is the worst outcome, so when in doubt the branch is skipped, with the reason. A
//! merge that fails, and Ctrl-C, take the branch back to the commit it started at, without
//! overwriting anything that is not committed.

mod all; // Every open branch, each after its bases.
mod below; // What a push would publish of commits that were taken off a base's upstream.
mod checks; // The state of the work tree, and what is in the way of a merge.
mod file_list; // The files that a message names.
mod own; // Which commits are the branch's own, as the reflogs say.
mod plan; // What would happen.
mod rebase; // The plan of a rebase: what is replayed and what is left out.
mod removed;
mod replay; // A rebase, and the proof that nothing got lost in it.
mod run; // Doing it.
mod simulate; // Merges that change nothing.
mod text; // What is said of a branch that is skipped.
mod undo; // The way back to the start.
mod update; // The step from the own upstream.

pub use all::{
    AllSession, Branch, Excluded, LeftAlone, Place, Recorded, removal_of_left_worktree,
    remove_left_worktrees,
};
pub use file_list::DiffTotals;
pub use plan::{Note, Plan, Push, Skip, Source, Step};
pub use rebase::{LeftOut, Listed, Why};
pub use replay::Replay;
pub use run::{Failure, Outcome, Pushed, Runner, execute};
pub use undo::Restored;

use crate::branches::{Branches, RemoteBranch};
use crate::fetch::Unfetched;
use crate::refs::{HEADS, remote_branches, remotes};
use crate::repo::Repo;
use crate::{Error, Oid, Result};
use plan::Given;

/// What is known before anything is fetched.
pub struct Session {
    /// The current branch. `None` while a rebase or a bisect has `HEAD` detached.
    branch: Option<String>,
    head: Oid,
    in_progress: Option<&'static str>,
    /// The remote branches before the fetch.
    before: Vec<RemoteBranch>,
}

/// What the run is asked to do, and what the fetch did.
pub struct Request<'r> {
    /// Push to the own upstream afterwards.
    pub push: bool,
    /// Whether the remotes were fetched in this run.
    pub fetched: bool,
    pub unfetched: &'r [Unfetched],
}

impl Session {
    /// Look at the repository before anything changes, the fetch included.
    ///
    /// # Errors
    ///
    /// Without a work tree, on a detached `HEAD`, on a branch without commits, and when git does
    /// not know who the user is.
    pub fn start(repo: &Repo) -> Result<Self> {
        if repo.work_tree().is_none() {
            return Err(Error::NoWorkTree);
        }
        let in_progress = checks::in_progress(repo);
        let branch = current_branch(repo)?;
        if branch.is_none() && in_progress.is_none() {
            return Err(Error::DetachedHead);
        }
        let head = head_commit(repo)?;
        checks::identity(repo)?;
        let before = remotes_now(repo)?;
        Ok(Self {
            branch,
            head,
            in_progress,
            before,
        })
    }

    /// What a run would do, after the fetch.
    ///
    /// # Errors
    ///
    /// When the repository cannot be read, or a merge cannot be simulated.
    pub fn plan(self, repo: &Repo, branches: &Branches, request: &Request<'_>) -> Result<Plan> {
        plan::make(repo, branches, self, request, Given::here(None)?)
    }

    /// As [`Self::plan`], with a rebase in place of each merge. With `force_with_lease` the push
    /// may replace commits of the upstream that a rebase has rewritten.
    ///
    /// # Errors
    ///
    /// When the repository cannot be read.
    pub fn plan_rebase(
        self,
        repo: &Repo,
        branches: &Branches,
        request: &Request<'_>,
        force_with_lease: bool,
    ) -> Result<Plan> {
        let given = Given::here(Some(force_with_lease))?;
        plan::make(repo, branches, self, request, given)
    }
}

/// The remote branches as they are now: a parent that the fetch prunes still counts in the run.
fn remotes_now(repo: &Repo) -> Result<Vec<RemoteBranch>> {
    let (branches, _) = remote_branches(repo, &remotes(repo)?)?;
    Ok(branches)
}

/// The commit that `HEAD` is at.
fn head_commit(repo: &Repo) -> Result<Oid> {
    repo.history()
        .refname_to_id("HEAD")
        .map_err(|e| match e.code() {
            git2::ErrorCode::UnbornBranch | git2::ErrorCode::NotFound => Error::Unborn,
            _ => e.into(),
        })
}

/// The branch that `HEAD` names, by its full ref: `None` when it is detached.
fn current_branch(repo: &Repo) -> Result<Option<String>> {
    let head = repo.history().find_reference("HEAD")?;
    let Some(target) = head.symbolic_target_bytes() else {
        return Ok(None);
    };
    let target = std::str::from_utf8(target)
        .map_err(|_| Error::Git("the name of the current branch is not UTF-8".to_string()))?;
    Ok(target.strip_prefix(HEADS).map(str::to_string))
}
