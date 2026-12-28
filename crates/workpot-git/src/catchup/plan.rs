//! What a run would do with the branch.

use super::checks;
use super::simulate::{Merged, Simulation};
use super::update::{FromUpstream, Update};
use super::{Request, Session};
use crate::base::{Answer, Base, Choice, Finder, Found, Status};
use crate::branches::{Branches, LocalBranch};
use crate::refs::{HEADS, written_name};
use crate::repo::Repo;
use crate::{Error, Oid, Result};
use std::path::PathBuf;

/// Where a step comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The own upstream.
    Upstream,
    /// A top base.
    Base,
}

/// One merge into the branch.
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
    /// The tree that the branch has after the step, as simulated.
    pub(super) tree: Oid,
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
    Changed(Vec<PathBuf>),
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
}

impl Push {
    /// Whether a push was asked for and does not happen.
    #[must_use]
    pub fn refused(&self) -> bool {
        !matches!(
            self,
            Self::NotAsked | Self::To { .. } | Self::UpToDate { .. }
        )
    }
}

/// What a run does with the current branch.
pub struct Plan {
    /// `None` while a rebase or a bisect has `HEAD` detached.
    pub branch: Option<String>,
    pub start: Oid,
    /// The branch is left alone, and `steps` is empty.
    pub skip: Option<Skip>,
    pub steps: Vec<Step>,
    pub notes: Vec<Note>,
    pub push: Push,
    /// What the upstream pointed at after the fetch, when there is something to push.
    pub(super) upstream_tip: Option<Oid>,
    /// The bases, when they were looked for, and the commands that settle their doubts.
    pub found: Option<Found>,
    pub choices: Vec<Vec<Choice>>,
    pub(super) simulation: Simulation,
}

/// The branch as far as the plan has brought it.
struct Sofar {
    /// A commit of the repository, or a simulated one.
    tip: Oid,
    /// The commits of the repository that it has.
    has: Vec<Oid>,
}

/// A commit that the plan can merge next, before it is simulated.
struct Candidate {
    source: Source,
    name: String,
    refname: String,
    commit: Oid,
    fast_forward: bool,
    /// The finished branches that this base takes the place of.
    finished: Vec<String>,
}

struct Planner<'r> {
    repo: &'r Repo,
    plan: Plan,
    result: Sofar,
}

pub(super) fn make(
    repo: &Repo,
    branches: &Branches,
    session: Session,
    request: &Request<'_>,
) -> Result<Plan> {
    let mut planner = Planner {
        repo,
        result: Sofar {
            tip: session.head,
            has: vec![session.head],
        },
        plan: Plan {
            branch: session.branch.clone(),
            start: session.head,
            skip: None,
            steps: Vec::new(),
            notes: Vec::new(),
            push: Push::NotAsked,
            upstream_tip: None,
            found: None,
            choices: Vec::new(),
            simulation: Simulation::new()?,
        },
    };
    let skip = match (session.in_progress, &session.branch) {
        (Some(operation), _) => Some(Skip::InProgress(operation)),
        (None, None) => return Err(Error::DetachedHead),
        (None, Some(name)) => planner.steps(branches, &session, name)?,
    };
    if skip.is_some() {
        planner.plan.steps.clear();
        planner.plan.notes.clear();
        if request.push {
            planner.plan.push = Push::Skipped;
        }
    } else if request.push
        && let Some(name) = &session.branch
    {
        planner.plan.push = planner.push(branches, name, request)?;
    }
    planner.plan.skip = skip;
    Ok(planner.plan)
}

impl Planner<'_> {
    /// Fill in the steps for the branch `name`, or say why there are none.
    fn steps(
        &mut self,
        branches: &Branches,
        session: &Session,
        name: &str,
    ) -> Result<Option<Skip>> {
        if let Some(skip) = self.unclean()? {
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
        if let Some(skip) = self.update(branches, session, name)? {
            return Ok(Some(skip));
        }
        self.bases(&bases)
    }

    /// Changes in the work tree that a merge must not meet.
    fn unclean(&self) -> Result<Option<Skip>> {
        let changed = checks::changed(self.repo)?;
        if !changed.is_empty() {
            return Ok(Some(Skip::Changed(changed)));
        }
        let hidden = checks::hidden(self.repo)?;
        Ok((!hidden.is_empty()).then_some(Skip::Hidden(hidden)))
    }

    /// Keep what was found of the bases in the plan, and give the top ones.
    fn look_for_bases(
        &mut self,
        branches: &Branches,
        session: &Session,
        name: &str,
    ) -> Result<(Status, Vec<Base>)> {
        let mut finder = Finder::new(self.repo, branches)?;
        finder.remember(&session.before);
        let found = finder.find(&format!("{HEADS}{name}"), &[])?;
        let status = found.answer.status();
        let bases = match &found.answer {
            Answer::Bases(graph) => graph.top().cloned().collect(),
            _ => Vec::new(),
        };
        self.plan.choices = finder.settle(&found)?;
        self.plan.found = Some(found);
        Ok((status, bases))
    }

    fn update(
        &mut self,
        branches: &Branches,
        session: &Session,
        name: &str,
    ) -> Result<Option<Skip>> {
        let Some(upstream) = local(branches, name).and_then(|b| branches.own_upstream(b)) else {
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
            Update::Merge => false,
        };
        self.add(Candidate {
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
            for behind in &base.behind {
                self.plan.notes.push(Note::Behind {
                    name: base.name.clone(),
                    lower: behind.name.clone(),
                    commits: behind.commits,
                });
            }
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
            let skip = self.add(Candidate {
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

    /// Simulate the merge into the result so far, and make it a step. The branch is skipped for
    /// a conflict, and for a file that is in the way.
    fn add(&mut self, next: Candidate) -> Result<Option<Skip>> {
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
                    self.result.tip = self.plan.simulation.commit(self.repo, tree, parents)?;
                    tree
                }
            }
        };
        let incoming = self
            .plan
            .simulation
            .added(self.repo, before, self.result.tip)?;
        let blocked = checks::in_the_way(self.repo, &incoming)?;
        if !blocked.is_empty() {
            return Ok(Some(Skip::InTheWay(blocked)));
        }
        self.result.has.push(next.commit);
        let written = written_name(self.repo.history(), &next.refname).to_string();
        self.plan.steps.push(Step {
            source: next.source,
            name: next.name,
            refname: next.refname,
            commit: next.commit,
            fast_forward: next.fast_forward,
            written,
            tree,
        });
        Ok(None)
    }

    fn push(&mut self, branches: &Branches, name: &str, request: &Request<'_>) -> Result<Push> {
        let Some(upstream) = local(branches, name).and_then(|b| branches.own_upstream(b)) else {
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
                before: &[],
            };
            if from.may_have_been_removed(tip)? {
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

    /// Whether the branch has `commit`, as far as the plan has brought it.
    fn has(&self, commit: Oid) -> Result<bool> {
        for part in &self.result.has {
            if self.repo.contains(*part, commit)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn local<'b>(branches: &'b Branches, name: &str) -> Option<&'b LocalBranch> {
    branches.local.iter().find(|branch| branch.name == name)
}
