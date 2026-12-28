//! What this run has done with the branches that came before, for the ones that are built on
//! them: where they are now, which of them failed, and whose push was held back.

use super::super::plan::{Plan, Push};
use super::super::run::{Outcome, Pushed};
use super::super::simulate::Merged;
use super::select::Candidate;
use super::{All, Branch};
use crate::base::{Answer, Found};
use crate::refs::HEADS;
use crate::{Oid, Result};

/// Where this run has taken a branch, or would.
pub(super) struct Moved {
    old: Oid,
    new: Oid,
    /// The remote-tracking branch that has `new` as well, after a push.
    pushed: Option<String>,
}

impl All<'_, '_> {
    /// The bases as they were recorded, at the tips that this run has given them. The fork
    /// commits stay. What a base that was rewritten held is that of the parent still.
    pub(super) fn as_moved(&self, found: &Found) -> Result<Found> {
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
    pub(super) fn moved_by_others(&self, candidate: &Candidate) -> Result<Option<String>> {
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
    pub(super) fn hold(&self, candidate: &Candidate, plan: &mut Plan) {
        if !plan.push.pushes() {
            return;
        }
        if let Some(below) = candidate.under.iter().find(|n| self.held.contains(*n)) {
            plan.push = Push::Held {
                below: below.clone(),
            };
        }
    }

    /// What the branches that are built on this one need to know.
    pub(super) fn note(&mut self, candidate: &Candidate, done: &mut Branch) {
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
        let pushes = done.plan.push.pushes() && !push_failed;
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
                Merged::Tree(tree) => tree,
                Merged::Conflict(_) => self.repo.history().find_commit(candidate.start)?.tree_id(),
            };
            self.simulation.commit(self.repo, tree, &[onto])
        };
        made()
            .inspect_err(|e| log::warn!("cannot simulate {}: {e}", candidate.name))
            .ok()
    }
}
