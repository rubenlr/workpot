//! Doing the plan of one branch, in its worktree or in a temporary one.

use super::super::plan::Skip;
use super::super::run::{Outcome, Pushed, Runner, execute, shown};
use super::super::undo::Restored;
use super::select::Candidate;
use super::{All, Branch, Place};
use crate::repo::Repo;
use crate::{Error, Result};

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
        let made = shown(command, &mut |printed| {
            said = printed.to_string();
            (runner.show)(printed);
        });
        let opened = made.and_then(|made| {
            if !made {
                let why = said.lines().last().unwrap_or("git worktree add failed");
                return Err(Error::Git(why.to_string()));
            }
            Repo::open_at(&checkout.path)
        });
        match opened {
            Ok(there) => {
                let outcome = execute(&there, &done.plan, runner);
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
                done.plan
                    .skip_for(Skip::NoWorktree(e.to_string()), self.request.push);
            }
        }
        Ok(())
    }
}
