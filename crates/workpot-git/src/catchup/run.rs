//! Does what a plan says.

use super::checks::{self, at_top};
use super::plan::{Plan, Push, Source, Step};
use super::undo::{Restored, Way};
use crate::refs::HEADS;
use crate::repo::Repo;
use crate::unattended::{printable, printable_line, read_all};
use crate::{Oid, Result};
use std::process::{Command, Stdio};

/// How git is run.
pub struct Runner<'a> {
    /// Whether a user is at the terminal, so that git and hooks can ask for something, and
    /// Ctrl-C reaches them.
    pub at_terminal: bool,
    /// Asked between the steps: whether the user wants to stop.
    pub stop: &'a dyn Fn() -> bool,
    /// What git and the hooks printed, safe to show.
    pub show: &'a mut dyn FnMut(&str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// The name of what was being merged.
    pub with: Option<String>,
    pub why: String,
    pub restored: Restored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    /// As [`Plan::push`] says why not.
    Not,
    Done,
    /// The local result stays.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every step was done.
    Done {
        head: Oid,
        pushed: Pushed,
    },
    Failed(Failure),
}

/// Do the steps of `plan`, then push if it says so. A plan that skips the branch does nothing.
///
/// A step that fails, or a wish to stop, takes the branch back to its start commit.
pub fn execute(repo: &Repo, plan: &Plan, runner: &mut Runner<'_>) -> Outcome {
    let Some(branch) = plan.branch.as_deref().filter(|_| plan.skip.is_none()) else {
        return Outcome::Done {
            head: plan.start,
            pushed: Pushed::Not,
        };
    };
    let way = Way {
        repo,
        branch,
        start: plan.start,
    };
    if let Err(why) = unchanged(repo, plan, branch) {
        return Outcome::Failed(Failure {
            with: None,
            why,
            restored: Restored::AtStart {
                changed: Vec::new(),
            },
        });
    }
    let mut at = plan.start;
    for step in &plan.steps {
        let failed = if (runner.stop)() {
            Some(("stopped".to_string(), None))
        } else {
            match merge(repo, plan, step, at, runner) {
                Ok(Merge::Done(now)) => {
                    at = now;
                    None
                }
                Ok(Merge::Failed(why)) => Some((why, Some(step.tree))),
                Ok(Merge::Moved(why)) => Some((why, None)),
                Err(e) => Some((e.to_string(), Some(step.tree))),
            }
        };
        if let Some((why, simulated)) = failed {
            return Outcome::Failed(Failure {
                with: Some(step.name.clone()),
                why,
                restored: way.back(at, simulated),
            });
        }
    }
    if (runner.stop)() {
        return Outcome::Failed(Failure {
            with: None,
            why: "stopped".to_string(),
            restored: way.back(at, None),
        });
    }
    let pushed = match &plan.push {
        Push::To { remote } => push(repo, branch, remote, at, runner),
        _ => Pushed::Not,
    };
    Outcome::Done { head: at, pushed }
}

/// Whether the branch and the work tree are still as they were planned for.
fn unchanged(repo: &Repo, plan: &Plan, branch: &str) -> std::result::Result<(), String> {
    let look = || -> Result<bool> {
        Ok(super::current_branch(repo)?.as_deref() == Some(branch)
            && repo.history().refname_to_id("HEAD")? == plan.start
            && checks::in_progress(repo).is_none()
            && checks::changed(repo)?.is_empty())
    };
    match look() {
        Ok(true) => Ok(()),
        Ok(false) => Err("the repository changed since it was looked at".to_string()),
        Err(e) => Err(e.to_string()),
    }
}

enum Merge {
    /// The commit that the branch is at now.
    Done(Oid),
    Failed(String),
    /// Something else moved the branch: it cannot be told what to take back.
    Moved(String),
}

fn merge(repo: &Repo, plan: &Plan, step: &Step, at: Oid, runner: &mut Runner<'_>) -> Result<Merge> {
    let incoming = plan.simulation.added(repo, at, step.tree)?;
    if let Some(path) = checks::in_the_way(repo, &incoming)?.first() {
        let path = printable_line(&path.to_string_lossy());
        return Ok(Merge::Failed(format!("{path} is in the way")));
    }
    let command = merge_command(repo, plan, step, runner.at_terminal)?;
    let ran = run(command, runner)?;
    if !ran {
        return Ok(Merge::Failed("git merge failed".to_string()));
    }
    let branch = plan.branch.as_deref();
    if super::current_branch(repo)?.as_deref() != branch {
        return Ok(Merge::Moved(
            "a hook switched to another branch".to_string(),
        ));
    }
    let now = repo.history().refname_to_id("HEAD")?;
    let parents: Vec<Oid> = repo.history().find_commit(now)?.parent_ids().collect();
    if now == step.commit || parents == [at, step.commit] {
        Ok(Merge::Done(now))
    } else {
        Ok(Merge::Moved("something else moved the branch".to_string()))
    }
}

/// `git merge` with every option that a setting of the user could change.
fn merge_command(repo: &Repo, plan: &Plan, step: &Step, at_terminal: bool) -> Result<Command> {
    let branch = plan.branch.as_deref().unwrap_or_default();
    let mut command = at_top(repo, git(repo, at_terminal));
    // `mergeOptions` can name a strategy that drops their side, and it cannot be turned off on
    // the command line. `-c` cannot write a key with `=`.
    if branch.contains('=') {
        let options = format!("branch.{branch}.mergeoptions");
        if repo.history().config()?.get_entry(&options).is_ok() {
            return Err(crate::Error::Git(format!(
                "remove {} from the config first",
                printable_line(&options)
            )));
        }
    } else {
        command.args(["-c", &format!("branch.{branch}.mergeoptions=--no-squash")]);
    }
    command.args([
        "-c",
        "rerere.enabled=false",
        "-c",
        "submodule.recurse=false",
        "merge",
        "--ff",
        "--no-squash",
        "--commit",
        "--no-edit",
        "--no-autostash",
        "--no-overwrite-ignore",
        "--strategy=ort",
    ]);
    // A ref that the fetch has pruned, or that has moved since, is merged by its commit.
    let still = repo.history().refname_to_id(&step.refname).ok() == Some(step.commit);
    if still {
        command.arg(&step.written);
    } else {
        let what = match step.source {
            Source::Upstream => "remote-tracking branch",
            Source::Base => "branch",
        };
        let message = format!("Merge {what} '{}' into {branch}", step.name);
        command.args(["-m", &message, &step.commit.to_string()]);
    }
    Ok(command)
}

fn git(repo: &Repo, at_terminal: bool) -> Command {
    if at_terminal {
        repo.git_for_the_user()
    } else {
        repo.git()
    }
}

/// Run git and show what it and the hooks printed. It goes to a file first: a reader that goes
/// away must not end git in the middle of a merge.
fn run(mut command: Command, runner: &mut Runner<'_>) -> Result<bool> {
    let mut output = tempfile::tempfile()?;
    command
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(output.try_clone()?));
    let status = command.status()?;
    let printed = printable(&String::from_utf8_lossy(&read_all(&mut output)?));
    if !printed.is_empty() {
        (runner.show)(&printed);
    }
    Ok(status.success())
}

/// A plain push of the branch to the branch of the same name: a bare `git push` can go to
/// `main`, and can take tags along.
fn push(repo: &Repo, branch: &str, remote: &str, at: Oid, runner: &mut Runner<'_>) -> Pushed {
    let refname = format!("{HEADS}{branch}");
    if repo.history().refname_to_id(&refname).ok() != Some(at) {
        return Pushed::Failed("the branch moved, so it was not pushed".to_string());
    }
    let mut command = at_top(repo, git(repo, runner.at_terminal));
    command.args([
        "push",
        "--no-follow-tags",
        "--recurse-submodules=no",
        "--",
        remote,
        &format!("{refname}:{refname}"),
    ]);
    match run(command, runner) {
        Ok(true) => Pushed::Done,
        Ok(false) => Pushed::Failed("git push failed".to_string()),
        Err(e) => Pushed::Failed(e.to_string()),
    }
}
