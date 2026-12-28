//! Rule 5.3: the nearest parent is the one that leaves the fewest unlanded commits in R that it
//! does not have. The answer is ambiguous only if a branch with an unknown relation is nearer than
//! that, or if there is no parent but such a branch.

use super::names::Speaks;
use super::parents::{Possible, Relation};
use super::{Candidate, Finder, Reason, Subject, candidate};
use crate::refs::HEADS;
use crate::{Oid, Result};

/// What rule 5 found as the source.
pub(super) enum Chosen {
    One {
        name: String,
        reason: Reason,
        /// The tips that give the fork commit.
        tips: Vec<Oid>,
    },
    Ambiguous(Vec<Candidate>),
    Nothing,
}

impl Finder<'_> {
    pub(super) fn nearest(&mut self, subject: &Subject, possible: &[Possible]) -> Result<Chosen> {
        let nearest = nearest_parent(possible);
        let unknown: Vec<&Possible> = possible
            .iter()
            .filter(|branch| {
                matches!(branch.relation, Relation::Unknown)
                    && nearest.is_none_or(|nearest| branch.distance < nearest)
            })
            .collect();
        let parents: Vec<(&Possible, &Reason)> = possible
            .iter()
            .filter(|branch| Some(branch.distance) == nearest)
            .filter_map(|branch| match &branch.relation {
                Relation::Parent(reason) => Some((branch, reason)),
                Relation::Unknown | Relation::Undecided => None,
            })
            .collect();
        if unknown.is_empty() && self.unjudged.is_empty() {
            match parents[..] {
                [] => return Ok(Chosen::Nothing),
                [(parent, reason)] => {
                    return Ok(Chosen::One {
                        name: parent.name.clone(),
                        reason: reason.clone(),
                        tips: parent.tips.clone(),
                    });
                }
                _ => {}
            }
        }
        let without_parent = parents.is_empty();
        let tied = parents.into_iter().map(|(parent, _)| parent);
        let mut candidates = Vec::new();
        for branch in unknown.into_iter().chain(tied) {
            candidates.extend(self.named_candidates(subject, &branch.name, &branch.tips)?);
        }
        // Without a parent, the target is a choice too.
        if without_parent {
            candidates.extend(self.target_candidates(subject)?);
        }
        Ok(Chosen::Ambiguous(candidates))
    }

    /// What rule 5.4 would take, as candidates.
    fn target_candidates(&mut self, subject: &Subject) -> Result<Vec<Candidate>> {
        Ok(match self.target(subject)? {
            Chosen::One { name, tips, .. } => {
                let fork = self.fork(subject.tip, &tips)?;
                match self.speaks(subject.tip, &name, subject.remote.as_deref())? {
                    Speaks::One(found) => vec![candidate(&found.refname, fork)],
                    Speaks::Diverged(_) | Speaks::Nothing => Vec::new(),
                }
            }
            Chosen::Ambiguous(targets) => targets,
            Chosen::Nothing => Vec::new(),
        })
    }

    /// The local branch, else every remote one.
    fn named_candidates(
        &mut self,
        subject: &Subject,
        name: &str,
        tips: &[Oid],
    ) -> Result<Vec<Candidate>> {
        let group = self.group(name).cloned().unwrap_or_default();
        if group.local.is_none() {
            return self.candidates(subject.tip, &group.remotes);
        }
        let fork = self.fork(subject.tip, tips)?;
        Ok(vec![candidate(&format!("{HEADS}{name}"), fork)])
    }
}

pub(super) fn nearest_parent(possible: &[Possible]) -> Option<usize> {
    possible
        .iter()
        .filter(|branch| matches!(branch.relation, Relation::Parent(_)))
        .map(|branch| branch.distance)
        .min()
}
