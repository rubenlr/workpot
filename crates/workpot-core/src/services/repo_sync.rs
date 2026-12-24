//! Pull or push one branch of a repo with the commands of the configuration.

use crate::AppState;
use crate::domain::Config;
use crate::error::{Result, WorkpotError};
use crate::infra::git::{self, checked_out_branch};
use crate::infra::unattended;
use crate::services::sync_cmd::build_sync_command;
use git2::{BranchType, Repository};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

const MAX_SUMMARY_CHARS: usize = 200;

/// A failed pull or push, for a place that has room for one line only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncFailure {
    pub summary: String,
    pub full_detail: String,
}

impl fmt::Display for SyncFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.summary.fmt(f)
    }
}

impl From<WorkpotError> for SyncFailure {
    fn from(error: WorkpotError) -> Self {
        match error {
            WorkpotError::GitFailed(printed) => Self {
                summary: summarize(&printed),
                full_detail: printed,
            },
            other => Self {
                summary: other.to_string(),
                full_detail: other.to_string(),
            },
        }
    }
}

fn summarize(printed: &str) -> String {
    let summary = find_line_containing(printed, "failed to push some refs")
        .map(str::to_string)
        .or_else(|| extract_hk_failure(printed))
        .or_else(|| last_non_empty_line(printed).map(str::to_string))
        .unwrap_or_default();
    truncate_summary(summary, MAX_SUMMARY_CHARS)
}

fn find_line_containing<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && line.contains(needle))
}

fn last_non_empty_line(text: &str) -> Option<&str> {
    text.lines()
        .map(str::trim)
        .rev()
        .find(|line| !line.is_empty())
}

fn extract_hk_failure(detail: &str) -> Option<String> {
    for line in detail.lines() {
        let trimmed = line.trim();
        if let Some(step) = trimmed.strip_prefix('✗') {
            let step = step.trim();
            if !step.is_empty() {
                return Some(format!("pre-push hook failed: {step}"));
            }
        }
        if trimmed.contains("ERROR") {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn truncate_summary(mut summary: String, max_len: usize) -> String {
    if summary.chars().count() > max_len {
        summary = summary.chars().take(max_len).collect();
        summary.push('…');
    }
    summary
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    Push,
    Pull,
}

impl SyncDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            SyncDirection::Push => "push",
            SyncDirection::Pull => "pull",
        }
    }

    pub fn parse(s: &str) -> std::result::Result<Self, String> {
        match s {
            "push" => Ok(SyncDirection::Push),
            "pull" => Ok(SyncDirection::Pull),
            other => Err(format!("invalid sync direction: {other}")),
        }
    }
}

/// What a pull or push has done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedBranch {
    pub branch: String,
    /// The worktree that the command ran in.
    pub folder: PathBuf,
    /// The end of what the command printed. Holds no passwords.
    pub output: String,
}

/// [`sync_branch`] for callers that show one line.
pub fn run_repo_sync(
    ctx: &AppState,
    repo_path: &str,
    branch: &str,
    direction: SyncDirection,
) -> std::result::Result<(), SyncFailure> {
    sync_branch(ctx, Path::new(repo_path), Some(branch), direction)?;
    Ok(())
}

/// Pull or push `branch` of a cataloged repo, or else the branch that is checked out, then
/// refresh the repo in the catalog.
///
/// Take the [`RepoTurn`](crate::RepoTurn) of the repo first.
pub fn sync_branch(
    ctx: &AppState,
    catalog_path: &Path,
    branch: Option<&str>,
    direction: SyncDirection,
) -> Result<SyncedBranch> {
    let launch_path = ctx.catalog_launch_path(catalog_path)?;
    let (folder, branch) = match direction {
        SyncDirection::Push => (launch_path.clone(), branch_to_push(&launch_path, branch)?),
        SyncDirection::Pull => worktree_to_pull(&launch_path, branch)?,
    };
    let command = sync_command(&ctx.config_snapshot()?, direction, &folder, &branch)?;
    let outcome = run(command);
    // Also after a failure: a pull that stops at a conflict changes the worktree.
    ctx.refresh_after_change(catalog_path, &launch_path);
    Ok(SyncedBranch {
        output: outcome?,
        branch,
        folder,
    })
}

fn branch_to_push(worktree: &Path, branch: Option<&str>) -> Result<String> {
    let Some(branch) = branch else {
        return current_branch(worktree);
    };
    git::check_branch_name(branch)?;
    let repo = Repository::open(worktree)
        .map_err(|_| WorkpotError::GitUnavailable(worktree.to_path_buf()))?;
    if repo.find_branch(branch, BranchType::Local).is_err() {
        return Err(WorkpotError::InvalidInput(format!(
            "there is no local branch {branch} in {}",
            worktree.display()
        )));
    }
    Ok(branch.to_string())
}

/// A pull merges into whatever is checked out, so it has to run where that is `branch`.
fn worktree_to_pull(worktree: &Path, branch: Option<&str>) -> Result<(PathBuf, String)> {
    let Some(branch) = branch else {
        return Ok((worktree.to_path_buf(), current_branch(worktree)?));
    };
    git::check_branch_name(branch)?;
    if checked_out_branch(worktree)?.as_deref() == Some(branch) {
        return Ok((worktree.to_path_buf(), branch.to_string()));
    }
    let elsewhere = git::list_worktree_rows(worktree)?
        .into_iter()
        .map(|(folder, _)| folder)
        // An unreadable worktree is logged and cannot be pulled in.
        .find(|folder| checked_out_branch(folder).ok().flatten().as_deref() == Some(branch));
    match elsewhere {
        Some(folder) => Ok((folder, branch.to_string())),
        None => Err(WorkpotError::InvalidInput(format!(
            "branch {branch} is not checked out in {}; a pull would merge it into another \
             branch, so switch to it first",
            worktree.display()
        ))),
    }
}

fn current_branch(worktree: &Path) -> Result<String> {
    let branch = checked_out_branch(worktree)?.ok_or_else(|| {
        WorkpotError::InvalidInput(format!(
            "no branch is checked out in {} (detached HEAD)",
            worktree.display()
        ))
    })?;
    // Git can have a branch `+main` checked out, and pushing that would force `main`.
    git::check_branch_name(&branch)?;
    Ok(branch)
}

fn sync_command(
    config: &Config,
    direction: SyncDirection,
    folder: &Path,
    branch: &str,
) -> Result<Command> {
    let template = match direction {
        SyncDirection::Push => &config.push_cmd,
        SyncDirection::Pull => &config.pull_cmd,
    };
    let (program, args) =
        build_sync_command(template, folder, branch).map_err(WorkpotError::InvalidInput)?;
    let mut command = Command::new(&program);
    git::prepare_git_command(&mut command, &program);
    unattended::forbid_questions(&mut command);
    command.args(args);
    Ok(command)
}

fn run(command: Command) -> Result<String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let finished = unattended::run(command)
        .map_err(|e| WorkpotError::GitFailed(format!("cannot run {program}: {e}")))?;
    if finished.status.success() {
        return Ok(finished.printed);
    }
    Err(WorkpotError::GitFailed(if finished.printed.is_empty() {
        format!("{program} {}", describe_exit(finished.status))
    } else {
        finished.printed
    }))
}

fn describe_exit(status: ExitStatus) -> String {
    status.code().map_or_else(
        || format!("was killed: {status}"),
        |code| format!("exited with status {code}"),
    )
}
