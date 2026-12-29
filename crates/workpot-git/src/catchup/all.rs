//! Every open branch, each after its bases. What the run needs of all of them is recorded before
//! the first change: moving a parent changes what git can find out about its children. Then each
//! branch is planned and done as the current one is, with the bases that were recorded and the
//! tips that this run has given them.
//!
//! A branch that has no worktree gets a temporary one, and only when there is something to do in
//! it. Each branch is pushed right after it is caught up, its bases first, so that a run that is
//! stopped leaves whole branches on the remote.
//!
//! When in doubt a branch is skipped, with what is built on it.

mod act; // Doing the plan of one branch.
mod moved; // What the run has done to the branches that others are built on.
mod place; // Where a branch is worked on.
mod select; // Which branches are worked on, and in which order.

pub use place::Place;
pub use select::{Excluded, LeftAlone};

use super::plan::{self, Given, Plan, Skip};
use super::run::{Outcome, Runner};
use super::simulate::Simulation;
use super::{Request, Session, checks, current_branch, remotes_now};
use crate::branches::{Branches, RemoteBranch};
use crate::repo::Repo;
use crate::worktree::{self, Temporaries};
use crate::{Error, Result};
use moved::Moved;
use select::Candidate;
use std::collections::{HashMap, HashSet};
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// What was done, or would be done, with one branch.
pub struct Branch {
    pub name: String,
    /// `None` for a branch that was skipped before that was looked at.
    pub place: Option<Place>,
    pub plan: Plan,
    /// `None` for a dry run.
    pub outcome: Option<Outcome>,
    /// A temporary worktree that holds something, and was not removed.
    pub kept: Option<PathBuf>,
}

/// What is known before anything is fetched.
pub struct AllSession {
    /// The remote branches before the fetch.
    before: Vec<RemoteBranch>,
}

impl AllSession {
    /// Look at the repository before anything changes, the fetch included.
    ///
    /// # Errors
    ///
    /// Without a work tree, and when git does not know who the user is.
    pub fn start(repo: &Repo) -> Result<Self> {
        if repo.work_tree().is_none() {
            return Err(Error::NoWorkTree);
        }
        checks::identity(repo)?;
        let before = remotes_now(repo)?;
        Ok(Self { before })
    }

    /// Record the start, the bases and the fork commits of every branch, after the fetch and
    /// before anything changes. Unless it is a `dry_run`, no other run over all branches can
    /// start until this one is dropped.
    ///
    /// # Errors
    ///
    /// When another run over all branches is at work, and when the repository cannot be read.
    pub fn record(self, repo: &Repo, branches: &Branches, dry_run: bool) -> Result<Recorded> {
        let lock = if dry_run { None } else { lock(repo)? };
        let (candidates, left_alone) = select::candidates(repo, branches, &self.before)?;
        Ok(Recorded {
            before: self.before,
            candidates,
            left_alone,
            _lock: lock,
        })
    }
}

/// One run over all branches at a time. The system drops the lock with the process.
fn lock(repo: &Repo) -> Result<Option<File>> {
    let path = repo
        .history()
        .commondir()
        .join("workpot-git-catchup-all.lock");
    let file = File::options().create(true).append(true).open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Err(Error::Git(
            "another `git catchup --all` is at work in this repository".to_string(),
        )),
        Err(TryLockError::Error(e)) => {
            log::warn!("cannot lock the repository: {e}");
            Ok(None)
        }
    }
}

/// Remove the temporary worktrees that runs which have died left behind. Gives those that hold
/// something, which stay.
///
/// # Errors
///
/// When the worktrees cannot be listed.
pub fn remove_left_worktrees(repo: &Repo) -> Result<Vec<PathBuf>> {
    worktree::remove_left(repo)
}

/// The command that removes a temporary worktree that was left, with all that is in it.
#[must_use]
pub fn removal_of_left_worktree(folder: &Path) -> String {
    format!(
        "git worktree remove --force --force {}",
        crate::restore::word(folder.as_os_str())
    )
}

/// Every branch of the run, as it was before the first change.
pub struct Recorded {
    before: Vec<RemoteBranch>,
    /// In the order in which they are worked on.
    candidates: Vec<Candidate>,
    left_alone: Vec<LeftAlone>,
    _lock: Option<File>,
}

impl Recorded {
    /// The branches that are not worked on, and are no failure.
    #[must_use]
    pub fn left_alone(&self) -> &[LeftAlone] {
        &self.left_alone
    }

    /// Catch up every branch, and tell `each` what became of it. Without a `runner` it is a dry
    /// run. `lease` is `Some` for a rebase, with whether the push may force.
    ///
    /// # Errors
    ///
    /// When the run cannot begin. What goes wrong with one branch skips that one.
    pub fn run(
        &self,
        repo: &Repo,
        branches: &Branches,
        request: &Request<'_>,
        lease: Option<bool>,
        mut runner: Option<&mut Runner<'_>>,
        each: &mut dyn FnMut(&Branch),
    ) -> Result<()> {
        let simulation = Rc::new(Simulation::new()?);
        // Without a run, what a branch would become is only simulated.
        if runner.is_none() {
            simulation.show_to(repo.history())?;
        }
        let mut all = All {
            repo,
            branches,
            request,
            lease,
            before: &self.before,
            simulation,
            temporaries: Temporaries::default(),
            moved: HashMap::new(),
            failed: HashSet::new(),
            held: HashSet::new(),
        };
        for candidate in &self.candidates {
            let branch = all.catch_up(candidate, runner.as_deref_mut());
            each(&branch);
        }
        Ok(())
    }
}

struct All<'r, 'q> {
    repo: &'r Repo,
    branches: &'r Branches,
    request: &'r Request<'q>,
    lease: Option<bool>,
    before: &'r [RemoteBranch],
    simulation: Rc<Simulation>,
    temporaries: Temporaries,
    moved: HashMap<String, Moved>,
    /// The branches that were skipped or failed.
    failed: HashSet<String>,
    /// The branches whose push did not happen, though it was asked for.
    held: HashSet<String>,
}

impl All<'_, '_> {
    fn catch_up(&mut self, candidate: &Candidate, runner: Option<&mut Runner<'_>>) -> Branch {
        let stopped = runner.as_ref().is_some_and(|runner| (runner.stop)());
        let mut done = match self.try_branch(candidate, stopped, runner) {
            Ok(done) => done,
            Err(e) => self.skipped(candidate, Skip::Unjudged(e.to_string())),
        };
        self.note(candidate, &mut done);
        done
    }

    fn skipped(&self, candidate: &Candidate, skip: Skip) -> Branch {
        let given = Given {
            simulation: Rc::clone(&self.simulation),
            lease: self.lease,
            bases: None,
            work_tree: false,
        };
        let name = &candidate.name;
        Branch {
            name: name.clone(),
            place: None,
            plan: Plan::skipped(&given, name, candidate.start, skip, self.request.push),
            outcome: None,
            kept: None,
        }
    }

    /// What keeps the branch from being looked at.
    fn refused(&self, candidate: &Candidate, stopped: bool) -> Option<Skip> {
        if stopped {
            return Some(Skip::Stopped);
        }
        if !candidate.cycle.is_empty() {
            return Some(Skip::EachOthersBase(candidate.cycle.clone()));
        }
        if let Some(skip) = &candidate.blocked {
            return Some(skip.clone());
        }
        let below: Vec<String> = candidate
            .under
            .iter()
            .filter(|name| self.failed.contains(*name))
            .cloned()
            .collect();
        (!below.is_empty()).then_some(Skip::BuiltOn(below))
    }

    fn try_branch(
        &mut self,
        candidate: &Candidate,
        stopped: bool,
        runner: Option<&mut Runner<'_>>,
    ) -> Result<Branch> {
        if let Some(skip) = self.refused(candidate, stopped) {
            return Ok(self.skipped(candidate, skip));
        }
        let dry_run = runner.is_none();
        let place = match place::find(self.repo, &candidate.name, dry_run)? {
            Ok(place) => place,
            Err(skip) => return Ok(self.skipped(candidate, skip)),
        };
        if !dry_run && let Some(name) = self.moved_by_others(candidate) {
            return Ok(self.skipped(candidate, Skip::Moved(name)));
        }
        let other = match &place {
            Place::Worktree(folder) => Some(self.open_worktree(folder, dry_run)?),
            Place::Current | Place::Temporary => None,
        };
        let repo = other.as_ref().unwrap_or(self.repo);
        if other.is_some() && switched_away(repo, &candidate.name)? {
            let skip = Skip::Moved(candidate.name.clone());
            return Ok(self.skipped(candidate, skip));
        }
        let mut plan = self.plan(repo, candidate, &place)?;
        self.hold(candidate, &mut plan);
        let has_work = plan.skip.is_none() && (!plan.steps.is_empty() || plan.push.pushes());
        if place == Place::Temporary
            && has_work
            && let Some(skip) = place::unfit(self.repo, candidate.start, &plan)?
        {
            plan.skip_for(skip, self.request.push);
        }
        let mut done = Branch {
            name: candidate.name.clone(),
            place: Some(place),
            plan,
            outcome: None,
            kept: None,
        };
        let Some(runner) = runner else {
            return Ok(done);
        };
        if done.plan.skip.is_some() {
            return Ok(done);
        }
        self.execute(repo, candidate, &mut done, has_work, runner)?;
        Ok(done)
    }

    /// The repository of the worktree that has the branch.
    fn open_worktree(&self, folder: &Path, dry_run: bool) -> Result<Repo> {
        let there = Repo::open_at(folder)?;
        // Another repository can be where the worktree was, such as a clone of this one.
        let common = |repo: &Repo| std::fs::canonicalize(repo.history().commondir());
        if common(&there)? != common(self.repo)? {
            return Err(Error::Git(format!(
                "{} is not a worktree of this repository any more",
                crate::unattended::printable_line(&folder.to_string_lossy())
            )));
        }
        if dry_run {
            self.simulation.show_to(there.history())?;
        }
        Ok(there)
    }

    fn plan(&self, repo: &Repo, candidate: &Candidate, place: &Place) -> Result<Plan> {
        let Some((found, choices)) = &candidate.found else {
            return Err(Error::Git("its bases were not looked for".to_string()));
        };
        let session = Session {
            branch: Some(candidate.name.clone()),
            head: candidate.start,
            in_progress: match place {
                Place::Temporary => None,
                Place::Current | Place::Worktree(_) => checks::in_progress(repo),
            },
            before: self.before.to_vec(),
        };
        let given = Given {
            simulation: Rc::clone(&self.simulation),
            lease: self.lease,
            bases: Some((self.as_moved(found)?, choices.clone())),
            work_tree: *place != Place::Temporary,
        };
        plan::make(repo, self.branches, session, self.request, given)
    }
}

/// Whether the worktree has left `branch` since it was found there, other than for an operation
/// that is not finished, which the plan reports.
fn switched_away(repo: &Repo, branch: &str) -> Result<bool> {
    Ok(current_branch(repo)?.as_deref() != Some(branch) && checks::in_progress(repo).is_none())
}
