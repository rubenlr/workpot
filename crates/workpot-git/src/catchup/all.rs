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

mod place; // Where a branch is worked on.
mod select; // Which branches are worked on, and in which order.

pub use place::Place;
pub use select::{Excluded, LeftAlone};

use super::plan::{self, Given, Plan, Push, Skip};
use super::run::{Outcome, Pushed, Runner, execute, shown};
use super::simulate::Simulation;
use super::undo::Restored;
use super::{Request, Session, checks, current_branch};
use crate::base::{Answer, Found};
use crate::branches::{Branches, RemoteBranch};
use crate::refs::{HEADS, remote_branches, remotes};
use crate::repo::Repo;
use crate::worktree::{self, Temporaries};
use crate::{Error, Oid, Result};
use select::Candidate;
use std::collections::{HashMap, HashSet};
use std::fs::{File, TryLockError};
use std::path::PathBuf;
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
        let (before, _) = remote_branches(repo, &remotes(repo)?)?;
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
            let branch = all.branch(candidate, runner.as_deref_mut());
            each(&branch);
        }
        Ok(())
    }
}

/// Where this run has taken a branch, or would.
struct Moved {
    old: Oid,
    new: Oid,
    /// The remote-tracking branch that has `new` as well, after a push.
    pushed: Option<String>,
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
    fn branch(&mut self, candidate: &Candidate, runner: Option<&mut Runner<'_>>) -> Branch {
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
        if !dry_run && let Some(name) = self.moved_by_others(candidate)? {
            return Ok(self.skipped(candidate, Skip::Moved(name)));
        }
        let other = match &place {
            Place::Worktree(folder) => {
                let other = Repo::open_at(folder)?;
                if dry_run {
                    self.simulation.show_to(other.history())?;
                }
                Some(other)
            }
            Place::Current | Place::Temporary => None,
        };
        let repo = other.as_ref().unwrap_or(self.repo);
        if matches!(place, Place::Worktree(_))
            && current_branch(repo)?.as_deref() != Some(candidate.name.as_str())
            && checks::in_progress(repo).is_none()
        {
            let skip = Skip::Moved(candidate.name.clone());
            return Ok(self.skipped(candidate, skip));
        }
        let mut plan = self.plan(repo, candidate, &place)?;
        self.hold(candidate, &mut plan);
        let works = plan.skip.is_none()
            && (!plan.steps.is_empty()
                || matches!(plan.push, Push::To { .. } | Push::Lease { .. }));
        if place == Place::Temporary
            && works
            && let Some(skip) = place::unfit(self.repo, candidate.start, &plan)?
        {
            plan.leave(skip);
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
        self.execute(repo, candidate, &mut done, works, runner)?;
        Ok(done)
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

    /// The bases as they were recorded, at the tips that this run has given them. The fork
    /// commits stay. What a base that was rewritten held is that of the parent still.
    fn as_moved(&self, found: &Found) -> Result<Found> {
        let mut found = found.clone();
        let Answer::Bases(graph) = &mut found.answer else {
            return Ok(found);
        };
        for base in &mut graph.bases {
            let moved = self.moved.iter().find(|(name, moved)| {
                base.refname.strip_prefix(HEADS) == Some(name.as_str())
                    || moved.pushed.as_deref() == Some(base.refname.as_str())
            });
            let Some((_, moved)) = moved.filter(|(_, moved)| moved.old != moved.new) else {
                continue;
            };
            if !self.repo.contains(moved.new, base.tip)? {
                base.former_tips.push(base.tip);
                base.replaced_tips.push(base.tip);
            }
            base.tips.push(moved.new);
            base.tip = moved.new;
        }
        Ok(found)
    }

    /// The name of the branch, or of one of its local bases, that is not where this run left it.
    fn moved_by_others(&self, candidate: &Candidate) -> Result<Option<String>> {
        let tip = |name: &str| {
            let refname = format!("{HEADS}{name}");
            self.repo.history().refname_to_id(&refname).ok()
        };
        if tip(&candidate.name) != Some(candidate.start) {
            return Ok(Some(candidate.name.clone()));
        }
        let Some((found, _)) = &candidate.found else {
            return Ok(None);
        };
        let Answer::Bases(graph) = &found.answer else {
            return Ok(None);
        };
        for base in &graph.bases {
            let Some(name) = base.refname.strip_prefix(HEADS) else {
                continue;
            };
            // A protected branch is not of this run, and only the recorded commit is merged.
            if self.branches.is_protected(name) {
                continue;
            }
            let expected = self.moved.get(name).map_or(base.tip, |moved| moved.new);
            if tip(name) != Some(expected) {
                return Ok(Some(name.to_string()));
            }
        }
        Ok(None)
    }

    /// Do not push what is built on a branch whose push did not happen: that would publish
    /// commits that were held back there.
    fn hold(&self, candidate: &Candidate, plan: &mut Plan) {
        if !matches!(plan.push, Push::To { .. } | Push::Lease { .. }) {
            return;
        }
        if let Some(below) = candidate.under.iter().find(|n| self.held.contains(*n)) {
            plan.push = Push::Held {
                below: below.clone(),
            };
        }
    }

    fn execute(
        &mut self,
        repo: &Repo,
        candidate: &Candidate,
        done: &mut Branch,
        works: bool,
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
            return Ok(());
        }
        if !works {
            done.outcome = Some(Outcome::Done {
                head: candidate.start,
                pushed: Pushed::Not,
            });
            return Ok(());
        }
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
                let outcome = execute(&there, &done.plan, &mut runner);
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
                done.plan.leave(Skip::NoWorktree(e.to_string()));
            }
        }
        Ok(())
    }

    /// What the branches that are built on this one need to know.
    fn note(&mut self, candidate: &Candidate, done: &mut Branch) {
        let name = candidate.name.clone();
        let failed = done.plan.skip.is_some()
            || matches!(done.outcome, Some(Outcome::Failed(_) | Outcome::Stale(_)));
        if failed {
            self.failed.insert(name.clone());
        }
        let push_failed = matches!(
            done.outcome,
            Some(Outcome::Done {
                pushed: Pushed::Failed(_),
                ..
            })
        );
        // A branch that has no upstream has nothing held back.
        let refused = done.plan.push.refused() && done.plan.push != Push::NoUpstream;
        if self.request.push && (failed || push_failed || refused) {
            self.held.insert(name.clone());
        }
        if failed {
            return;
        }
        let new = match &done.outcome {
            Some(Outcome::Done { head, .. }) => Some(*head),
            Some(_) => None,
            None => self.would_be(candidate, &done.plan),
        };
        let Some(new) = new else {
            return;
        };
        let pushes = matches!(done.plan.push, Push::To { .. } | Push::Lease { .. }) && !push_failed;
        let pushed = pushes.then(|| {
            self.branches
                .local
                .iter()
                .find(|branch| branch.name == name)
                .and_then(|branch| self.branches.own_upstream(branch))
                .map(|upstream| upstream.tracking.clone())
        });
        self.moved.insert(
            name,
            Moved {
                old: candidate.start,
                new,
                pushed: pushed.flatten(),
            },
        );
    }

    /// Where a dry run would leave the branch: the commit that was simulated, or, for a rebase
    /// that replays commits, one that stands for its result on the new base.
    fn would_be(&self, candidate: &Candidate, plan: &Plan) -> Option<Oid> {
        if plan.steps.is_empty() {
            return Some(candidate.start);
        }
        plan.result.or_else(|| self.stand_in(candidate, plan))
    }

    fn stand_in(&self, candidate: &Candidate, plan: &Plan) -> Option<Oid> {
        let onto = plan.steps.last()?.commit;
        let made = || -> Result<Oid> {
            let tree = match self.simulation.merge(self.repo, onto, candidate.start)? {
                super::simulate::Merged::Tree(tree) => tree,
                super::simulate::Merged::Conflict(_) => {
                    self.repo.history().find_commit(candidate.start)?.tree_id()
                }
            };
            self.simulation.commit(self.repo, tree, &[onto])
        };
        made()
            .inspect_err(|e| log::warn!("cannot simulate {}: {e}", candidate.name))
            .ok()
    }
}
