//! Doing the plan of one branch, in its worktree or in a temporary one.

use super::super::current_branch;
use super::super::plan::Skip;
use super::super::run::{Outcome, Pushed, Runner, execute, execute_holding, shown};
use super::super::undo::Restored;
use super::select::Candidate;
use super::{All, Branch, Place};
use crate::repo::Repo;
use crate::{Error, Result};
use rustix::process::Signal;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

impl All<'_, '_> {
    pub(super) fn execute(
        &mut self,
        repo: &Repo,
        candidate: &Candidate,
        done: &mut Branch,
        has_work: bool,
        runner: &mut Runner<'_>,
    ) -> Result<()> {
        // What git and the hooks print is said to be of this branch.
        let mut header = Some(format!(
            "{}:",
            crate::unattended::shown_name(&candidate.name)
        ));
        let Runner {
            at_terminal,
            stop,
            show,
        } = runner;
        let mut show_named = |printed: &str| {
            if let Some(header) = header.take() {
                show(&header);
            }
            show(printed);
        };
        let mut runner = Runner {
            at_terminal: *at_terminal,
            stop: *stop,
            show: &mut show_named,
        };
        if done.place != Some(Place::Temporary) {
            done.outcome = Some(execute(repo, &done.plan, &mut runner));
        } else if has_work {
            self.execute_in_temporary(candidate, done, &mut runner)?;
        } else {
            done.outcome = Some(Outcome::Done {
                head: candidate.start,
                pushed: Pushed::Not,
            });
        }
        Ok(())
    }

    /// Do the plan in a worktree that is made for it, and removed again unless it holds
    /// something.
    fn execute_in_temporary(
        &mut self,
        candidate: &Candidate,
        done: &mut Branch,
        runner: &mut Runner<'_>,
    ) -> Result<()> {
        let (command, checkout) =
            self.temporaries
                .add(self.repo, &candidate.name, runner.at_terminal)?;
        let mut said = String::new();
        let busy = checkout.busy();
        let mut show = |printed: &str| {
            said = printed.to_string();
            (runner.show)(printed);
        };
        let ended = shown(command, &mut show, Some(&busy));
        // Ctrl-C ends `git worktree add` too: that is no fault of the branch. At a terminal git
        // can be gone before the signal has reached this process, so how git ended counts too.
        let stopped =
            (runner.stop)() || (runner.at_terminal && ended.as_ref().is_ok_and(interrupted));
        let opened = ended.and_then(|ended| {
            if !ended.success() {
                let why = said.lines().last().unwrap_or("git worktree add failed");
                return Err(Error::Git(why.to_string()));
            }
            Repo::open_at(&checkout.path)
        });
        match opened {
            Ok(there) => {
                if let Some(why) = self.not_as_here(&there, &candidate.name)? {
                    done.kept = checkout.discard(self.repo);
                    done.plan.skip_for(Skip::NoWorktree(why), self.request.push);
                    return Ok(());
                }
                let outcome = execute_holding(&there, &done.plan, runner, Some(&busy));
                checkout.settled();
                let whole = !matches!(
                    &outcome,
                    Outcome::Failed(failure) if matches!(failure.restored, Restored::Left { .. })
                );
                done.outcome = Some(outcome);
                done.kept = checkout.end(self.repo, whole);
            }
            Err(e) => {
                checkout.settled();
                done.kept = checkout.end(self.repo, true);
                let why = if stopped {
                    Skip::Stopped
                } else {
                    Skip::NoWorktree(e.to_string())
                };
                done.plan.skip_for(why, self.request.push);
            }
        }
        Ok(())
    }

    /// Why git would not do in the new worktree `there` what it would do here.
    fn not_as_here(&self, there: &Repo, branch: &str) -> Result<Option<String>> {
        // Git takes a name such as `-x` for no branch, and checks out a commit.
        if current_branch(there)?.as_deref() != Some(branch) {
            return Ok(Some("git did not check out the branch itself".to_string()));
        }
        // `includeIf "gitdir:"`, and settings of one worktree only, such as who commits.
        if settings(there)? != settings(self.repo)? {
            return Ok(Some(
                "git has other settings there, such as who commits or which hooks run".to_string(),
            ));
        }
        Ok(None)
    }
}

/// Whether a signal that asks a run to stop ended git.
fn interrupted(ended: &ExitStatus) -> bool {
    ended.signal().is_some_and(|signal| {
        [Signal::INT, Signal::TERM, Signal::HUP]
            .iter()
            .any(|stop| stop.as_raw() == signal)
    })
}

/// Every setting in force, but those that say where a worktree is.
fn settings(repo: &Repo) -> Result<Vec<(String, String)>> {
    let mut settings = repo.config(".")?;
    settings.retain(|(key, _)| key != "core.worktree" && key != "core.bare");
    Ok(settings)
}
