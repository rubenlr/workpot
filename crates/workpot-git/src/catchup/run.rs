//! Does what a plan says.

use super::checks::{self, KEEP_SUBMODULES, at_top};
use super::file_list::file_list;
use super::own;
use super::plan::{Plan, Push, Source, Step};
use super::rebase::{LeftOut, Why, subject};
use super::replay::{self, Replay, Replayed, Wrong};
use super::simulate::Simulation;
use super::undo::{Restored, Tried, Way, is_result};
use crate::fetch::remote_tip;
use crate::refs::HEADS;
use crate::repo::Repo;
use crate::sandbox::Sandbox;
use crate::unattended::{printable, printable_line};
use crate::{Error, Oid, Result};
use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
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
    /// The name of the step that failed: what was merged, or rebased onto.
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

impl Outcome {
    /// Whether something of the plan was not done: a step or the push failed, or the plan was
    /// stale.
    #[must_use]
    pub fn incomplete(&self) -> bool {
        match self {
            Self::Failed(_) | Self::Stale(_) => true,
            Self::Done { pushed, .. } => matches!(pushed, Pushed::Failed(_)),
        }
    }
}

/// Why a run that the user stopped failed.
const STOPPED: &str = "stopped";

/// Do the steps of `plan`, then push if it says so. A plan that skips the branch does nothing.
///
/// A step that fails, or a wish to stop, takes the branch back to its start commit.
pub fn execute(repo: &Repo, plan: &Plan, runner: &mut Runner<'_>) -> Outcome {
    execute_holding(repo, plan, runner, None)
}

/// [`execute`], with `held` as what git writes to: see [`shown`].
pub(super) fn execute_holding(
    repo: &Repo,
    plan: &Plan,
    runner: &mut Runner<'_>,
    held: Option<&Path>,
) -> Outcome {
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
    // Held until the end: the way back of one run would take apart what another one is doing.
    let _lock = match lock(repo) {
        Ok(lock) => lock,
        Err(why) => return Outcome::Stale(why),
    };
    if let Err(why) = unchanged(repo, plan, branch) {
        return Outcome::Stale(why);
    }
    plan.emptied.borrow_mut().clear();
    let mut run = Run {
        repo,
        branch,
        simulation: &plan.simulation,
        runner,
        held,
        copied: HashMap::new(),
        emptied: Vec::new(),
    };
    let done = run
        .run_steps(&plan.steps, plan.start)
        .and_then(|at| run.kept_everything(plan, at).map(|()| at));
    let at = match done {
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
        Push::To { remote } => run.push(remote, plan.upstream_tip, at, false),
        Push::Lease { remote } => run.push(remote, plan.upstream_tip, at, true),
        _ => Pushed::Not,
    };
    run.note_emptied(plan);
    Outcome::Done { head: at, pushed }
}

/// Run git and show what it and the hooks printed. It goes to a file first: a reader that goes
/// away must not end git in the middle of a merge.
///
/// With `held`, that file is written to, and locked: git and all that it starts keep it open, and
/// so keep it locked for as long as any of them runs, also when this process is killed.
pub(super) fn shown(
    mut command: Command,
    show: &mut dyn FnMut(&str),
    held: Option<&Path>,
) -> Result<bool> {
    let mut output = match held {
        Some(path) => {
            let file = File::options().read(true).append(true).open(path)?;
            // Shared: what a hook left running must not stop the next command.
            if let Err(e) = file.lock_shared() {
                log::warn!("cannot lock {}: {e}", path.display());
            }
            file
        }
        None => tempfile::tempfile()?,
    };
    let from = output.seek(SeekFrom::End(0))?;
    command
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::from(output.try_clone()?));
    let status = command.status()?;
    let mut bytes = Vec::new();
    output.seek(SeekFrom::Start(from))?;
    output.read_to_end(&mut bytes)?;
    let printed = printable(&String::from_utf8_lossy(&bytes));
    if !printed.is_empty() {
        show(&printed);
    }
    Ok(status.success())
}

/// One run at a time changes a work tree. The system drops the lock with the process.
fn lock(repo: &Repo) -> std::result::Result<Option<File>, String> {
    let path = repo.git_dir().join("workpot-git-catchup.lock");
    let file = File::options()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open the lock of this work tree: {e}"))?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Err("another `git catchup` is at work here".to_string()),
        // A file system without locks must not stop the command.
        Err(TryLockError::Error(e)) => {
            log::warn!("cannot lock this work tree: {e}");
            Ok(None)
        }
    }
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

/// How one step went.
enum Ran {
    /// The commit that the branch is at now.
    Done(Oid),
    Failed(String),
    /// Something else moved the branch: it cannot be told what to take back.
    Moved(String),
    /// Git did the step, and its result is not taken: the branch is at `at` now.
    Rejected {
        at: Oid,
        why: String,
    },
}

impl Ran {
    fn switched() -> Self {
        Self::Moved("a hook switched to another branch".to_string())
    }

    fn moved_by_others() -> Self {
        Self::Moved("something else moved the branch".to_string())
    }
}

/// Why not every step was done, and what there is to take back.
struct Halt<'s> {
    /// The name of the step, when one failed.
    with: Option<String>,
    why: String,
    /// The commit that the last step that was done left the branch at.
    at: Oid,
    /// The step that failed, when git may have done some of it.
    tried: Option<Tried<'s>>,
}

/// A plan that is being done.
struct Run<'p, 'r, 'a> {
    repo: &'p Repo,
    branch: &'p str,
    simulation: &'p Simulation,
    runner: &'r mut Runner<'a>,
    /// What git writes to, in a temporary worktree.
    held: Option<&'p Path>,
    /// What a rebase has made of each commit that it replayed.
    copied: HashMap<Oid, Oid>,
    /// The commits that a rebase dropped as empty, by what they were before this run.
    emptied: Vec<Oid>,
}

impl Run<'_, '_, '_> {
    /// Do the steps in their order, from `start`, and give the commit that the branch is at
    /// then. A wish to stop counts before each one, and after the last.
    fn run_steps<'s>(
        &mut self,
        steps: &'s [Step],
        start: Oid,
    ) -> std::result::Result<Oid, Box<Halt<'s>>> {
        let mut at = start;
        for step in steps {
            let attempt = Tried {
                commit: step.commit,
                tree: step.tree,
                replay: step.rebase.as_ref().map(|replay| &replay.commits[..]),
            };
            let (why, tried) = if (self.runner.stop)() {
                (STOPPED.to_string(), None)
            } else {
                let done = match &step.rebase {
                    Some(replay) => self.rebase(step, replay, at),
                    None => self.merge(step, at),
                };
                match done {
                    Ok(Ran::Done(now)) => {
                        at = now;
                        continue;
                    }
                    Ok(Ran::Failed(why)) => (why, Some(attempt)),
                    Ok(Ran::Moved(why)) => (why, None),
                    Ok(Ran::Rejected { at: now, why }) => {
                        at = now;
                        (why, None)
                    }
                    Err(e) => (printable_line(&e.to_string()), Some(attempt)),
                }
            };
            return Err(Box::new(Halt {
                with: Some(step.name.clone()),
                why,
                at,
                tried,
            }));
        }
        if (self.runner.stop)() {
            return Err(Box::new(Halt {
                with: None,
                why: STOPPED.to_string(),
                at,
                tried: None,
            }));
        }
        Ok(at)
    }

    /// Where `HEAD` is after git has run. `None` when it is not on the branch any more.
    fn head_on_branch(&self) -> Result<Option<Oid>> {
        if super::current_branch(self.repo)?.as_deref() != Some(self.branch) {
            return Ok(None);
        }
        Ok(Some(self.repo.history().refname_to_id("HEAD")?))
    }

    fn merge(&mut self, step: &Step, at: Oid) -> Result<Ran> {
        let incoming = self.simulation.added(self.repo, at, step.tree)?;
        if let Some(why) = checks::first_in_the_way(self.repo, &incoming)? {
            return Ok(Ran::Failed(why));
        }
        let command = self.merge_command(step)?;
        if !self.shown(command)? {
            return Ok(Ran::Failed("git merge failed".to_string()));
        }
        let Some(now) = self.head_on_branch()? else {
            return Ok(Ran::switched());
        };
        if is_result(self.repo, now, at, step.commit)? {
            Ok(Ran::Done(now))
        } else {
            Ok(Ran::moved_by_others())
        }
    }

    /// What the commit that the plan knows is called now, and whether it is still there.
    fn now_called(&self, commit: Oid) -> Option<Oid> {
        if self.emptied.contains(&commit) {
            return None;
        }
        Some(*self.copied.get(&commit).unwrap_or(&commit))
    }

    /// `git rebase --onto`, and then the proof that the result has every commit that it was given,
    /// or that the new base has its change.
    fn rebase(&mut self, step: &Step, replay: &Replay, at: Oid) -> Result<Ran> {
        // An update before has made copies of what the branch had.
        let commits: Vec<(Oid, Oid)> = replay
            .commits
            .iter()
            .filter_map(|&old| Some((old, self.now_called(old)?)))
            .collect();
        let given: Vec<Oid> = commits.iter().map(|&(_, commit)| commit).collect();
        let incoming = self
            .simulation
            .added_by_replay(self.repo, at, step.commit, &given)?;
        if let Some(why) = checks::first_in_the_way(self.repo, &incoming)? {
            return Ok(Ran::Failed(why));
        }
        let fork = self.now_called(replay.fork).unwrap_or(replay.fork);
        let command = replay::command(self.git(), step.commit, fork);
        if !self.shown(command)? {
            return self.rebase_failed();
        }
        let Some(now) = self.head_on_branch()? else {
            return Ok(Ran::switched());
        };
        if !replay::produced(self.repo, self.branch, at, now, step.commit)? {
            return Ok(if now == at {
                Ran::Failed("git rebase did nothing".to_string())
            } else {
                Ran::moved_by_others()
            });
        }
        let sandbox = Sandbox::new(&self.repo.history().commondir().join("objects"))?;
        let replayed = match replay::verify(self.repo, &sandbox, step.commit, now, &given) {
            Ok(Ok(replayed)) => replayed,
            Ok(Err(wrong)) => {
                let why = self.wrong(&wrong)?;
                return Ok(Ran::Rejected { at: now, why });
            }
            Err(e) => {
                let why = printable_line(&format!("the result cannot be checked: {e}"));
                return Ok(Ran::Rejected { at: now, why });
            }
        };
        let made = own::walk(self.repo, now, &[step.commit])?;
        self.record(replay, commits, &replayed, made);
        Ok(Ran::Done(now))
    }

    fn rebase_failed(&self) -> Result<Ran> {
        let conflicts = replay::conflicted(self.repo)?;
        Ok(Ran::Failed(if conflicts.is_empty() {
            "git rebase failed".to_string()
        } else {
            let paths: Vec<_> = conflicts.iter().map(|p| p.to_string_lossy()).collect();
            // Further in than the lines of how it was put back, which follow.
            format!(
                "git rebase has conflicts:{}",
                file_list(&paths, None, 4, false)
            )
        }))
    }

    /// Note what a rebase made of `commits`, by what each was before this run and what it was
    /// given as. `made` are the commits of the result, in the order of those that were copied.
    fn record(
        &mut self,
        replay: &Replay,
        commits: Vec<(Oid, Oid)>,
        replayed: &Replayed,
        made: Vec<Oid>,
    ) {
        for (old, commit) in commits {
            if replayed.emptied.contains(&commit) {
                self.emptied.push(old);
            }
        }
        for (commit, copy) in replayed.copied.iter().zip(made) {
            let old = replay
                .commits
                .iter()
                .find(|&&old| self.now_called(old) == Some(*commit));
            if let Some(&old) = old {
                self.copied.insert(old, copy);
            }
        }
    }

    fn wrong(&self, wrong: &Wrong) -> Result<String> {
        Ok(match wrong {
            Wrong::Commit(commit) => {
                let subject = printable_line(&subject(self.repo, *commit)?);
                format!(
                    "the rebase did not keep {commit} ({subject}) as it was: a hook, a setting, a merge driver or an attribute changed it, or it cannot be checked"
                )
            }
            Wrong::More => "the rebase made commits of its own".to_string(),
        })
    }

    /// Each commit that the branch or its update had is in the result, or is left out for a
    /// reason that is known.
    fn kept_everything<'s>(&self, plan: &Plan, at: Oid) -> std::result::Result<(), Box<Halt<'s>>> {
        let lost = || -> Result<Option<Oid>> {
            for &commit in &plan.must_keep {
                let explained = self.emptied.contains(&commit)
                    || self.copied.contains_key(&commit)
                    || plan.left_out.iter().any(|out| out.commit == commit)
                    || self.repo.contains(at, commit)?;
                if !explained {
                    return Ok(Some(commit));
                }
            }
            Ok(None)
        };
        let why = match lost() {
            Ok(None) => return Ok(()),
            Ok(Some(commit)) => format!("{commit} would not be in the result"),
            Err(e) => printable_line(&format!("the result cannot be checked: {e}")),
        };
        Err(Box::new(Halt {
            with: None,
            why,
            at,
            tried: None,
        }))
    }

    fn note_emptied(&self, plan: &Plan) {
        let emptied = self.emptied.iter().filter_map(|&commit| {
            Some(LeftOut {
                commit,
                subject: subject(self.repo, commit).ok()?,
                why: Why::Empty,
            })
        });
        *plan.emptied.borrow_mut() = emptied.collect();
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

    fn shown(&mut self, command: Command) -> Result<bool> {
        shown(command, &mut *self.runner.show, self.held)
    }

    /// Git that fails in the middle of a checkout, such as for a filter that does, leaves files
    /// that it had written and does not track: they are named with those that changed.
    fn with_leftovers(&self, restored: Restored, plan: &Plan) -> Restored {
        let Restored::AtStart { mut changed } = restored else {
            return restored;
        };
        let written = plan.steps.iter().try_for_each(|step| {
            // For a rebase, what each replayed commit brings can be left too.
            let incoming = match &step.rebase {
                Some(replay) => self.simulation.added_by_replay(
                    self.repo,
                    plan.start,
                    step.commit,
                    &replay.commits,
                )?,
                None => self.simulation.added(self.repo, plan.start, step.tree)?,
            };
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
    /// With `lease`, the push replaces the commit that was checked, and no other.
    fn push(&mut self, remote: &str, expected: Option<Oid>, at: Oid, lease: bool) -> Pushed {
        let refname = format!("{HEADS}{}", self.branch);
        if self.repo.history().refname_to_id(&refname).ok() != Some(at) {
            return Pushed::Failed("the branch moved, so it was not pushed".to_string());
        }
        if let Some(why) = self.upstream_changed(remote, expected, at) {
            return Pushed::Failed(why);
        }
        let mut command = self.git();
        command.args(["push", "--no-follow-tags", "--recurse-submodules=no"]);
        if lease {
            let Some(expected) = expected else {
                return Pushed::Failed("there is nothing to replace".to_string());
            };
            command.arg(format!("--force-with-lease={refname}:{expected}"));
        }
        command.args(["--", remote, &format!("{refname}:{refname}")]);
        match self.shown(command) {
            Ok(true) => Pushed::Done,
            Ok(false) => Pushed::Failed("git push failed".to_string()),
            Err(e) => Pushed::Failed(e.to_string()),
        }
    }
}
