//! Does what a plan says.

use super::checks::{self, KEEP_SUBMODULES, at_top};
use super::plan::{Plan, Push, Source, Step};
use super::simulate::Simulation;
use super::undo::{Restored, Tried, Way, is_result};
use crate::fetch::remote_tip;
use crate::refs::HEADS;
use crate::repo::Repo;
use crate::unattended::{printable, printable_line, read_all};
use crate::{Error, Oid, Result};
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
    /// The repository is no longer as it was planned for, for this reason: this run changed
    /// nothing.
    Stale(String),
}

/// Why a run that the user stopped failed.
const STOPPED: &str = "stopped";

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
        return Outcome::Stale(why);
    }
    let mut run = Run {
        repo,
        branch,
        simulation: &plan.simulation,
        runner,
    };
    let at = match run.merge_all(&plan.steps, plan.start) {
        Ok(at) => at,
        Err(halt) => {
            return Outcome::Failed(Failure {
                with: halt.with,
                why: halt.why,
                restored: run.with_leftovers(way.back(halt.at, halt.tried), plan),
            });
        }
    };
    let pushed = match &plan.push {
        Push::To { remote } => run.push(remote, plan.upstream_tip, at),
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

/// Why not every step was done, and what there is to take back.
struct Halt {
    /// The name of what was being merged.
    with: Option<String>,
    why: String,
    /// The commit that the last step that was done left the branch at.
    at: Oid,
    /// The step that failed, when git may have done some of it.
    tried: Option<Tried>,
}

/// A plan that is being done.
struct Run<'p, 'r, 'a> {
    repo: &'p Repo,
    branch: &'p str,
    simulation: &'p Simulation,
    runner: &'r mut Runner<'a>,
}

impl Run<'_, '_, '_> {
    /// Do the merges in their order, from `start`, and give the commit that the branch is at
    /// then. A wish to stop counts before each one, and after the last.
    fn merge_all(&mut self, steps: &[Step], start: Oid) -> std::result::Result<Oid, Halt> {
        let mut at = start;
        for step in steps {
            let ran = Tried {
                commit: step.commit,
                tree: step.tree,
            };
            let (why, tried) = if (self.runner.stop)() {
                (STOPPED.to_string(), None)
            } else {
                match self.merge(step, at) {
                    Ok(Merge::Done(now)) => {
                        at = now;
                        continue;
                    }
                    Ok(Merge::Failed(why)) => (why, Some(ran)),
                    Ok(Merge::Moved(why)) => (why, None),
                    Err(e) => (e.to_string(), Some(ran)),
                }
            };
            return Err(Halt {
                with: Some(step.name.clone()),
                why,
                at,
                tried,
            });
        }
        if (self.runner.stop)() {
            return Err(Halt {
                with: None,
                why: STOPPED.to_string(),
                at,
                tried: None,
            });
        }
        Ok(at)
    }

    fn merge(&mut self, step: &Step, at: Oid) -> Result<Merge> {
        let incoming = self.simulation.added(self.repo, at, step.tree)?;
        if let Some(why) = checks::first_in_the_way(self.repo, &incoming)? {
            return Ok(Merge::Failed(why));
        }
        let command = self.merge_command(step)?;
        if !self.shown(command)? {
            return Ok(Merge::Failed("git merge failed".to_string()));
        }
        if super::current_branch(self.repo)?.as_deref() != Some(self.branch) {
            return Ok(Merge::Moved(
                "a hook switched to another branch".to_string(),
            ));
        }
        let now = self.repo.history().refname_to_id("HEAD")?;
        if is_result(self.repo, now, at, step.commit)? {
            Ok(Merge::Done(now))
        } else {
            Ok(Merge::Moved("something else moved the branch".to_string()))
        }
    }

    /// `git merge` with every option that a setting of the user could change.
    fn merge_command(&self, step: &Step) -> Result<Command> {
        let branch = self.branch;
        let mut command = self.git();
        self.disarm_merge_options(&mut command)?;
        command
            .args(["-c", "rerere.enabled=false"])
            .args(KEEP_SUBMODULES)
            .args([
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
        let still = self.repo.history().refname_to_id(&step.refname).ok() == Some(step.commit);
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

    /// `mergeOptions` can name a strategy that drops their side, and it cannot be turned off on
    /// the command line. `-c` cannot write a key with `=`.
    fn disarm_merge_options(&self, command: &mut Command) -> Result<()> {
        let branch = self.branch;
        if !branch.contains('=') {
            command.args(["-c", &format!("branch.{branch}.mergeoptions=--no-squash")]);
            return Ok(());
        }
        let options = format!("branch.{branch}.mergeoptions");
        if self.repo.history().config()?.get_entry(&options).is_ok() {
            return Err(Error::Git(format!(
                "remove {} from the config first",
                printable_line(&options)
            )));
        }
        Ok(())
    }

    /// Git at the top of the work tree, with the terminal when a user is at it.
    fn git(&self) -> Command {
        let command = if self.runner.at_terminal {
            self.repo.git_for_the_user()
        } else {
            self.repo.git()
        };
        at_top(self.repo, command)
    }

    /// Run git and show what it and the hooks printed. It goes to a file first: a reader that
    /// goes away must not end git in the middle of a merge.
    fn shown(&mut self, mut command: Command) -> Result<bool> {
        let mut output = tempfile::tempfile()?;
        command
            .stdout(Stdio::from(output.try_clone()?))
            .stderr(Stdio::from(output.try_clone()?));
        let status = command.status()?;
        let printed = printable(&String::from_utf8_lossy(&read_all(&mut output)?));
        if !printed.is_empty() {
            (self.runner.show)(&printed);
        }
        Ok(status.success())
    }

    /// Git that fails in the middle of a checkout, such as for a filter that does, leaves files
    /// that it had written and does not track: they are named with those that changed.
    fn with_leftovers(&self, restored: Restored, plan: &Plan) -> Restored {
        let Restored::AtStart { mut changed } = restored else {
            return restored;
        };
        let written = plan.steps.iter().try_for_each(|step| {
            let incoming = self.simulation.added(self.repo, plan.start, step.tree)?;
            for path in checks::in_the_way(self.repo, &incoming)? {
                if !changed.contains(&path) {
                    changed.push(path);
                }
            }
            Ok::<_, Error>(())
        });
        if let Err(e) = written {
            log::warn!("cannot look for files that git has left: {e}");
        }
        Restored::AtStart { changed }
    }

    /// Why the branch must not be pushed to an upstream that was at `expected`. A plain push
    /// would create a branch that somebody has deleted since the fetch, and bring back commits
    /// that somebody has taken off it.
    fn upstream_changed(&self, remote: &str, expected: Option<Oid>, at: Oid) -> Option<String> {
        let refname = format!("{HEADS}{}", self.branch);
        match remote_tip(self.repo, remote, &refname, self.runner.at_terminal) {
            Ok(Some(now)) if Some(now) == expected || now == at => None,
            Ok(Some(_)) => Some("the upstream changed during the run".to_string()),
            Ok(None) => Some("the upstream was deleted during the run".to_string()),
            Err(e) => Some(format!("cannot ask the remote: {e}")),
        }
    }

    /// A plain push of the branch to the branch of the same name: a bare `git push` can go to
    /// `main`, and can take tags along.
    fn push(&mut self, remote: &str, expected: Option<Oid>, at: Oid) -> Pushed {
        let refname = format!("{HEADS}{}", self.branch);
        if self.repo.history().refname_to_id(&refname).ok() != Some(at) {
            return Pushed::Failed("the branch moved, so it was not pushed".to_string());
        }
        if let Some(why) = self.upstream_changed(remote, expected, at) {
            return Pushed::Failed(why);
        }
        let mut command = self.git();
        command.args([
            "push",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--",
            remote,
            &format!("{refname}:{refname}"),
        ]);
        match self.shown(command) {
            Ok(true) => Pushed::Done,
            Ok(false) => Pushed::Failed("git push failed".to_string()),
            Err(e) => Pushed::Failed(e.to_string()),
        }
    }
}
