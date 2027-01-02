//! What a run would do with the branch.

use super::checks;
use super::file_list::DiffTotals;
use super::rebase::{LeftOut, Listed};
use super::replay::Replay;
use super::simulate::{Merged, Simulation};
use super::update::{FromUpstream, Update};
use super::{Request, Session};
use crate::base::{Answer, Base, Choice, Finder, Found, Status};
use crate::branches::{Branches, LocalBranch, RemoteBranch, Upstream};
use crate::refs::{HEADS, written_name};
use crate::repo::Repo;
use crate::{Error, Oid, Result};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

/// Where a step comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The own upstream.
    Upstream,
    /// A top base.
    Base,
}

/// One merge into the branch, or one rebase of it.
#[derive(Debug, Clone)]
pub struct Step {
    pub source: Source,
    /// Such as `origin/main`.
    pub name: String,
    /// The full ref name.
    pub refname: String,
    /// The commit that is merged.
    pub commit: Oid,
    pub fast_forward: bool,
    /// What git is given: a name that it reads as this ref, for the message of the merge.
    pub(super) written: String,
    /// The tree that the merge makes, as simulated. For a rebase, the tree of [`Self::commit`].
    pub(super) tree: Oid,
    /// What is replayed onto [`Self::commit`], for a rebase.
    pub rebase: Option<Replay>,
}

/// Something to say about a top base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The branch has all of it already.
    Contained { name: String },
    /// It arrives with a later one.
    Through { name: String, via: String },
    /// It lacks commits of a base below it, which are not merged directly.
    Behind {
        name: String,
        lower: String,
        commits: usize,
    },
}

/// Why the branch is left as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    InProgress(&'static str),
    Changed {
        paths: Vec<PathBuf>,
        /// When there are too many to name, and git can count them.
        totals: Option<DiffTotals>,
    },
    Hidden(Vec<PathBuf>),
    Protected,
    NoBase,
    Ambiguous,
    /// Somebody took commits off the upstream that the branch still has. `reset` when the branch
    /// has nothing that was not there once.
    Removed {
        upstream: String,
        reset: bool,
    },
    /// The branch was rewritten after its last push.
    Rewritten {
        upstream: String,
    },
    Unrelated {
        with: String,
    },
    InTheWay(Vec<PathBuf>),
    Conflict {
        with: String,
        paths: Vec<String>,
        /// Finished branches that the base takes the place of.
        finished: Vec<String>,
    },
    /// The branch has commits that a target has and its upstream does not, such as after a
    /// fast-forward to `main`, and the upstream has new commits: a rebase onto it would copy
    /// them.
    TargetCommits {
        upstream: String,
    },
    /// `--rebase` needs the reflogs to tell which commits are the branch's own.
    NoReflog,
    /// Another worktree, in this folder, has the branch checked out, or is rebasing it.
    Elsewhere(PathBuf),
    /// A rebase goes onto one base only.
    SeveralBases(Vec<String>),
    /// A rebase would flatten them.
    Merges(Vec<Listed>),
    /// It cannot be shown that these commits are the branch's own. `command` rebases it by hand.
    Uncertain {
        commits: Vec<Listed>,
        command: String,
    },
    /// These commits would not be in the result, without a reason that allows it.
    WouldLose {
        commits: Vec<Listed>,
        command: String,
    },
    /// The push would replace commits of the upstream, which needs `--force-with-lease`.
    NeedsLease {
        upstream: String,
    },
    /// With `--all`: this branch, or one of them, is built on branches that were not caught up.
    BuiltOn(Vec<String>),
    /// These branches are each other's base.
    EachOthersBase(Vec<String>),
    /// Git that a run which was killed had started still works on it, in this temporary
    /// worktree.
    AtWork(PathBuf),
    /// Its worktree, in this folder, is locked.
    Locked(PathBuf),
    /// Its worktree is not there any more.
    Missing(PathBuf),
    /// It needs a temporary worktree, which would not have the submodules.
    Submodules,
    /// It needs a temporary worktree, which would not have the hooks in this folder.
    Hooks(PathBuf),
    /// No temporary worktree could be made, for this reason.
    NoWorktree(String),
    /// Something else moved it, or one of its bases, during the run.
    Moved(String),
    /// It could not be judged, for this reason.
    Unjudged(String),
    /// The run was stopped before it got here.
    Stopped,
}

/// What happens with the push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Push {
    NotAsked,
    To {
        remote: String,
    },
    /// The upstream has the result already.
    UpToDate {
        remote: String,
    },
    NoUpstream,
    UpstreamGone,
    NotFetched,
    FetchFailed {
        remote: String,
    },
    /// The branch is skipped.
    Skipped,
    /// Git keeps no reflog, so commits that were taken off the upstream cannot be seen.
    NoReflog,
    /// The reflog of the upstream starts after the branch had commits that are not there, so it
    /// cannot be known whether they were taken off.
    Unknowable {
        remote: String,
        branch: String,
    },
    /// The upstream has commits that the result does not have.
    Diverged {
        remote: String,
    },
    /// The push replaces what the upstream has, which a rebase has rewritten.
    Lease {
        remote: String,
    },
    /// `--force-with-lease` was given, and no rebase has rewritten what the upstream has.
    NotRewritten {
        remote: String,
    },
    /// Commits that the branch had were removed from the upstream: a copy of one would bring it
    /// back.
    TakenOff {
        remote: String,
    },
    /// Commits that were removed from the upstream of `base`, which the branch is built on: the
    /// push would publish them, or copies, on the upstream of the branch.
    TakenOffBelow {
        remote: String,
        base: String,
        /// Such as `origin/parent`.
        upstream: String,
    },
    /// With `--all`: the push of this branch, which it is built on, did not happen.
    Held {
        below: String,
    },
}

impl Push {
    /// Whether the plan has something to send.
    pub(super) fn pushes(&self) -> bool {
        matches!(self, Self::To { .. } | Self::Lease { .. })
    }

    /// Whether a push was asked for and does not happen.
    #[must_use]
    pub fn refused(&self) -> bool {
        !matches!(
            self,
            Self::NotAsked | Self::To { .. } | Self::Lease { .. } | Self::UpToDate { .. }
        )
    }
}

/// What a run does with the current branch.
pub struct Plan {
    /// `None` while a rebase or a bisect has `HEAD` detached.
    pub branch: Option<String>,
    pub start: Oid,
    /// The branch is skipped, and `steps` is empty.
    pub skip: Option<Skip>,
    pub steps: Vec<Step>,
    pub notes: Vec<Note>,
    pub push: Push,
    /// What the upstream pointed at after the fetch, when there is something to push.
    pub(super) upstream_tip: Option<Oid>,
    /// The bases, when they were looked for, and the commands that settle their doubts.
    pub found: Option<Found>,
    pub choices: Vec<Vec<Choice>>,
    pub(super) simulation: Rc<Simulation>,
    /// Whether the run rebases.
    pub rebase: bool,
    /// The commits of the branch that a rebase leaves out, as far as that is known before.
    pub left_out: Vec<LeftOut>,
    /// The branch is skipped for a conflict with a base whose parent has landed, and `--rebase`
    /// can be tried.
    pub suggest_rebase: bool,
    /// What a rebase has to keep, or leave out for a reason.
    pub(super) must_keep: Vec<Oid>,
    /// The commit that the plan expects the branch to end at, which can be a simulated one.
    /// `None` when a rebase has yet to make it.
    pub(super) result: Option<Oid>,
    /// What git dropped as empty when the plan was executed.
    pub(super) emptied: RefCell<Vec<LeftOut>>,
}

impl Plan {
    /// The commits that git dropped from the branch, as the new base has exactly their change.
    /// Known once the plan is executed.
    #[must_use]
    pub fn emptied(&self) -> Vec<LeftOut> {
        self.emptied.borrow().clone()
    }

    /// Skip the branch for `skip`: nothing is left to do, and a push that was asked for does
    /// not happen.
    pub(super) fn skip_for(&mut self, skip: Skip, push_asked: bool) {
        self.steps.clear();
        self.notes.clear();
        self.left_out.clear();
        if push_asked {
            self.push = Push::Skipped;
        }
        self.skip = Some(skip);
    }

    /// The plan of a branch that is skipped before anything of it is looked at.
    pub(super) fn skipped(given: &Given, branch: &str, start: Oid, skip: Skip, push: bool) -> Self {
        let mut plan = Self::new(given, Some(branch.to_string()), start);
        plan.skip_for(skip, push);
        plan
    }

    fn new(given: &Given, branch: Option<String>, start: Oid) -> Self {
        Self {
            branch,
            start,
            skip: None,
            steps: Vec::new(),
            notes: Vec::new(),
            push: Push::NotAsked,
            upstream_tip: None,
            found: None,
            choices: Vec::new(),
            simulation: Rc::clone(&given.simulation),
            rebase: given.lease.is_some(),
            left_out: Vec::new(),
            suggest_rebase: false,
            must_keep: Vec::new(),
            result: None,
            emptied: RefCell::default(),
        }
    }
}

/// What a plan is made with, besides the session.
pub(super) struct Given {
    pub(super) simulation: Rc<Simulation>,
    /// `Some` for a rebase, with whether the push may force.
    pub(super) lease: Option<bool>,
    /// The bases, when they were looked for before, with the commands that settle their doubts.
    pub(super) bases: Option<(Found, Vec<Vec<Choice>>)>,
    /// Whether there is a work tree to look at: a branch that has none yet gets a fresh one.
    pub(super) work_tree: bool,
}

impl Given {
    /// For the branch that is checked out, with nothing known before.
    pub(super) fn here(lease: Option<bool>) -> Result<Self> {
        Ok(Self {
            simulation: Rc::new(Simulation::new()?),
            lease,
            bases: None,
            work_tree: true,
        })
    }
}

/// The branch as far as the plan has brought it.
struct Sofar {
    /// A commit of the repository, or a simulated one.
    tip: Oid,
    /// The commits of the repository that it has.
    has: Vec<Oid>,
}

/// A commit that the plan can merge, or rebase onto, next.
pub(super) struct Candidate {
    pub(super) source: Source,
    pub(super) name: String,
    pub(super) refname: String,
    pub(super) commit: Oid,
    pub(super) fast_forward: bool,
    /// The finished branches that this base takes the place of.
    pub(super) finished: Vec<String>,
}

pub(super) struct Planner<'r> {
    pub(super) repo: &'r Repo,
    pub(super) plan: Plan,
    result: Sofar,
    /// The remote branches before the fetch.
    pub(super) before: Vec<RemoteBranch>,
    work_tree: bool,
}

pub(super) fn make(
    repo: &Repo,
    branches: &Branches,
    session: Session,
    request: &Request<'_>,
    mut given: Given,
) -> Result<Plan> {
    let lease = given.lease;
    let mut plan = Plan::new(&given, session.branch.clone(), session.head);
    if let Some((found, choices)) = given.bases.take() {
        plan.found = Some(found);
        plan.choices = choices;
    }
    let mut planner = Planner {
        repo,
        before: session.before.clone(),
        result: Sofar {
            tip: session.head,
            has: vec![session.head],
        },
        plan,
        work_tree: given.work_tree,
    };
    let mut skip = match (session.in_progress, &session.branch) {
        (Some(operation), _) => Some(Skip::InProgress(operation)),
        (None, None) => return Err(Error::DetachedHead),
        (None, Some(name)) => planner.steps(branches, &session, name)?,
    };
    if skip.is_none()
        && request.push
        && let Some(name) = &session.branch
    {
        skip = planner.plan_push(branches, name, request, lease)?;
    }
    Ok(planner.finish(skip, request))
}

impl Planner<'_> {
    /// Fill in the steps for the branch `name`, or say why there are none.
    fn steps(
        &mut self,
        branches: &Branches,
        session: &Session,
        name: &str,
    ) -> Result<Option<Skip>> {
        if self.work_tree
            && let Some(skip) = self.unclean()?
        {
            return Ok(Some(skip));
        }
        // The bases are those of the start: the update must not change what is looked for.
        let (status, bases) = self.look_for_bases(branches, session, name)?;
        match status {
            Status::Protected => return Ok(Some(Skip::Protected)),
            Status::NoBase => return Ok(Some(Skip::NoBase)),
            Status::Ambiguous => return Ok(Some(Skip::Ambiguous)),
            Status::Found => {}
        }
        if self.work_tree
            && let Some(folder) = checks::elsewhere(self.repo, name)?
        {
            return Ok(Some(Skip::Elsewhere(folder)));
        }
        if self.plan.rebase
            && let Some(skip) = self.may_rebase(branches, name, &bases)?
        {
            return Ok(Some(skip));
        }
        if let Some(skip) = self.update(branches, session, name)? {
            return Ok(Some(skip));
        }
        if self.plan.rebase {
            // What the update takes has to be in the result too.
            if let Some(step) = self.plan.steps.last() {
                let taken = branches.unlanded(self.repo, step.commit)?;
                for commit in taken {
                    if !self.repo.contains(self.plan.start, commit)? {
                        self.plan.must_keep.push(commit);
                    }
                }
            }
            return match bases.first() {
                Some(base) => self.rebase_on_base(branches, name, base),
                None => Ok(Some(Skip::NoBase)),
            };
        }
        let skip = self.bases(&bases)?;
        if let Some(Skip::Conflict { finished, .. }) = &skip {
            self.plan.suggest_rebase = !finished.is_empty()
                && bases.len() == 1
                && self.unlanded_merges(branches, name)?.is_empty();
        }
        Ok(skip)
    }

    /// Decide about the push, which can still skip the branch.
    fn plan_push(
        &mut self,
        branches: &Branches,
        name: &str,
        request: &Request<'_>,
        lease: Option<bool>,
    ) -> Result<Option<Skip>> {
        match lease {
            None => self.plan.push = self.push(branches, name, request)?,
            Some(lease) => match self.push_rewritten(branches, name, request, lease)? {
                Ok(push) => self.plan.push = push,
                Err(refused) => return Ok(Some(refused)),
            },
        }
        if self.plan.push.pushes()
            && let Some(refused) = self.taken_off_below(branches, name)?
        {
            self.plan.push = refused;
        }
        Ok(None)
    }

    /// The plan, without anything to do when the branch is skipped.
    fn finish(mut self, skip: Option<Skip>, request: &Request<'_>) -> Plan {
        if let Some(skip) = skip {
            self.plan.skip_for(skip, request.push);
        }
        // A rebase that replays commits has no result before it runs.
        self.plan.result = Some(self.result.tip).filter(|tip| !tip.is_zero());
        self.plan
    }

    /// What of `incoming` would replace a file that is not tracked.
    fn blocked(&self, incoming: &[PathBuf]) -> Result<Vec<PathBuf>> {
        if self.work_tree {
            checks::in_the_way(self.repo, incoming)
        } else {
            Ok(Vec::new())
        }
    }

    /// Changes in the work tree that a merge must not meet.
    fn unclean(&self) -> Result<Option<Skip>> {
        let changed = checks::changed(self.repo)?;
        if !changed.is_empty() {
            let totals = checks::totals_of_many(self.repo, &changed);
            return Ok(Some(Skip::Changed {
                paths: changed,
                totals,
            }));
        }
        let hidden = checks::hidden(self.repo)?;
        Ok((!hidden.is_empty()).then_some(Skip::Hidden(hidden)))
    }

    /// Keep what was found of the bases in the plan, and give the top ones. What was found
    /// before stands.
    fn look_for_bases(
        &mut self,
        branches: &Branches,
        session: &Session,
        name: &str,
    ) -> Result<(Status, Vec<Base>)> {
        if self.plan.found.is_none() {
            let mut finder = Finder::new(self.repo, branches)?;
            finder.remember(&session.before);
            let found = finder.find(&format!("{HEADS}{name}"), &[])?;
            self.plan.choices = finder.settle(&found)?;
            self.plan.found = Some(found);
        }
        let Some(found) = &self.plan.found else {
            return Ok((Status::NoBase, Vec::new()));
        };
        let bases = match &found.answer {
            Answer::Bases(graph) => graph.top().cloned().collect(),
            _ => Vec::new(),
        };
        Ok((found.answer.status(), bases))
    }

    fn update(
        &mut self,
        branches: &Branches,
        session: &Session,
        name: &str,
    ) -> Result<Option<Skip>> {
        let Some(upstream) = own_upstream(branches, name) else {
            return Ok(None);
        };
        let Some(tip) = upstream.tip else {
            return Ok(None);
        };
        let from = FromUpstream {
            repo: self.repo,
            branches,
            branch: name,
            tip: session.head,
            upstream,
            before: &session.before,
        };
        let fast_forward = match from.update(tip)? {
            Update::Nothing => return Ok(None),
            Update::Skip(skip) => return Ok(Some(skip)),
            Update::FastForward => true,
            Update::Merge if self.plan.rebase => {
                return self.rebase_on_upstream(branches, upstream, tip);
            }
            Update::Merge => false,
        };
        self.add_merge(Candidate {
            source: Source::Upstream,
            name: upstream.short_name(),
            refname: upstream.tracking.clone(),
            commit: tip,
            fast_forward,
            finished: Vec::new(),
        })
    }

    /// One merge for each top base that the branch does not get anyway, in their order.
    fn bases(&mut self, bases: &[Base]) -> Result<Option<Skip>> {
        for (position, base) in bases.iter().enumerate() {
            self.note_behind(base);
            let name = base.name.clone();
            if self.has(base.tip)? {
                self.plan.notes.push(Note::Contained { name });
                continue;
            }
            let mut through = None;
            for later in &bases[position + 1..] {
                if self.repo.contains(later.tip, base.tip)? {
                    through = Some(later.name.clone());
                    break;
                }
            }
            if let Some(via) = through {
                self.plan.notes.push(Note::Through { name, via });
                continue;
            }
            // A simulated commit is in no repository: nothing fast-forwards from it.
            let fast_forward = self.result.has.last() == Some(&self.result.tip)
                && self.repo.contains(base.tip, self.result.tip)?;
            let skip = self.add_merge(Candidate {
                source: Source::Base,
                name,
                refname: base.refname.clone(),
                commit: base.tip,
                fast_forward,
                finished: base.finished.clone(),
            })?;
            if skip.is_some() {
                return Ok(skip);
            }
        }
        Ok(None)
    }

    pub(super) fn note_behind(&mut self, base: &Base) {
        for behind in &base.behind {
            self.plan.notes.push(Note::Behind {
                name: base.name.clone(),
                lower: behind.name.clone(),
                commits: behind.commits,
            });
        }
    }

    /// Simulate the merge into the result so far, and make it a step. The branch is skipped for
    /// a conflict, and for a file that is in the way.
    pub(super) fn add_merge(&mut self, next: Candidate) -> Result<Option<Skip>> {
        let before = self.result.tip;
        let tree = if next.fast_forward {
            let tree = self.repo.history().find_commit(next.commit)?.tree_id();
            self.result.tip = next.commit;
            tree
        } else {
            match self.plan.simulation.merge(self.repo, before, next.commit)? {
                Merged::Conflict(paths) => {
                    return Ok(Some(Skip::Conflict {
                        with: next.name,
                        paths,
                        finished: next.finished,
                    }));
                }
                Merged::Tree(tree) => {
                    let parents = [before, next.commit];
                    self.result.tip = self.plan.simulation.commit(self.repo, tree, &parents)?;
                    tree
                }
            }
        };
        let incoming = self
            .plan
            .simulation
            .added(self.repo, before, self.result.tip)?;
        let blocked = self.blocked(&incoming)?;
        if !blocked.is_empty() {
            return Ok(Some(Skip::InTheWay(blocked)));
        }
        self.result.has.push(next.commit);
        self.push_step(next, tree, None);
        Ok(None)
    }

    /// Make a rebase a step. Conflicts are not predicted: git tries it. The branch is skipped for
    /// a file that is in the way of the new base or of any commit that is replayed.
    pub(super) fn add_rebase(&mut self, next: Candidate, replay: Replay) -> Result<Option<Skip>> {
        let history = self.repo.history();
        let tree = history.find_commit(next.commit)?.tree_id();
        let now = self
            .plan
            .steps
            .last()
            .map_or(self.plan.start, |step| step.commit);
        let incoming =
            self.plan
                .simulation
                .added_by_replay(self.repo, now, next.commit, &replay.commits)?;
        let blocked = self.blocked(&incoming)?;
        if !blocked.is_empty() {
            return Ok(Some(Skip::InTheWay(blocked)));
        }
        // What the branch has then: the new base, and copies of what is replayed.
        self.result.has = vec![next.commit];
        self.result.tip = if replay.commits.is_empty() {
            next.commit
        } else {
            Oid::ZERO_SHA1
        };
        let next = Candidate {
            fast_forward: false,
            ..next
        };
        self.push_step(next, tree, Some(replay));
        Ok(None)
    }

    fn push_step(&mut self, next: Candidate, tree: Oid, rebase: Option<Replay>) {
        let written = written_name(self.repo.history(), &next.refname).to_string();
        self.plan.steps.push(Step {
            source: next.source,
            name: next.name,
            refname: next.refname,
            commit: next.commit,
            fast_forward: next.fast_forward,
            written,
            tree,
            rebase,
        });
    }

    pub(super) fn push(
        &mut self,
        branches: &Branches,
        name: &str,
        request: &Request<'_>,
    ) -> Result<Push> {
        let Some(upstream) = own_upstream(branches, name) else {
            return Ok(Push::NoUpstream);
        };
        let Some(tip) = upstream.tip else {
            return Ok(Push::UpstreamGone);
        };
        let remote = upstream.remote.clone();
        self.plan.upstream_tip = Some(tip);
        Ok(if !request.fetched {
            Push::NotFetched
        } else if request.unfetched.iter().any(|u| u.remote == remote) {
            Push::FetchFailed { remote }
        } else if self.result.tip == tip {
            Push::UpToDate { remote }
        } else if !checks::keeps_reflogs(self.repo)? {
            Push::NoReflog
        } else if self.has(tip)? {
            let from = FromUpstream {
                repo: self.repo,
                branches,
                branch: name,
                tip: self.plan.start,
                upstream,
                before: &self.before,
            };
            if let Some(refused) = self.copies_taken_off(from, tip)? {
                refused
            } else if from.may_have_been_removed(tip)? {
                Push::Unknowable {
                    remote,
                    branch: name.to_string(),
                }
            } else {
                Push::To { remote }
            }
        } else {
            Push::Diverged { remote }
        })
    }

    /// The commits that a push would add to an upstream at `theirs`, by what they are before the
    /// run: those of the start and of what is merged or rebased onto, but not those that a
    /// rebase leaves out.
    pub(super) fn to_be_added(&self, theirs: Oid, targets: &[Oid]) -> Result<Vec<Oid>> {
        let mut walk = self.repo.history().revwalk()?;
        for &part in self.result.has.iter().chain([&self.plan.start]) {
            walk.push(part)?;
        }
        for &there in targets.iter().chain([&theirs]) {
            walk.hide(there)?;
        }
        let mut added = walk.collect::<std::result::Result<Vec<_>, _>>()?;
        added.retain(|commit| !self.plan.left_out.iter().any(|out| out.commit == *commit));
        Ok(added)
    }

    /// Whether the branch has `commit`, as far as the plan has brought it.
    pub(super) fn has(&self, commit: Oid) -> Result<bool> {
        for part in &self.result.has {
            if self.repo.contains(*part, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(super) fn own_upstream<'b>(branches: &'b Branches, name: &str) -> Option<&'b Upstream> {
    local(branches, name).and_then(|branch| branches.own_upstream(branch))
}

pub(super) fn local<'b>(branches: &'b Branches, name: &str) -> Option<&'b LocalBranch> {
    branches.local.iter().find(|branch| branch.name == name)
}
