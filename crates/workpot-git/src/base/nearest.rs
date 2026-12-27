//! Rule 6: the nearest parent is the one that leaves the fewest unlanded commits in R that it
//! does not have. The answer is ambiguous only if a branch with an unknown relation is nearer than
//! that, or if there is no parent but such a branch.

use super::parents::{Possible, Relation};
use super::targets::Pick;
use super::{
    Answer, Base, Candidate, Finder, Kinship, Reason, Subject, candidate, remote_refname,
    short_name,
};
use crate::refs::HEADS;
use crate::{Oid, Result};

impl Finder<'_> {
    /// `None` when no branch is a parent or could be one.
    pub(super) fn nearest(
        &mut self,
        subject: &Subject,
        possible: &[Possible],
        created_from: Option<&str>,
    ) -> Result<Option<Answer>> {
        let nearest = nearest_parent(possible);
        let unknown: Vec<&Possible> = possible
            .iter()
            .filter(|branch| {
                matches!(branch.relation, Relation::Unknown)
                    && nearest.is_none_or(|nearest| branch.distance < nearest)
            })
            .collect();
        let parents = parents_at(possible, nearest, created_from);
        if unknown.is_empty() && self.unjudged.is_empty() {
            match parents[..] {
                [] => return Ok(None),
                [(parent, kinship)] => {
                    return self.take_parent(subject, parent, kinship).map(Some);
                }
                _ => {}
            }
        }
        let tied = parents.into_iter().map(|(parent, _)| parent).collect();
        self.ambiguous(subject, unknown, tied).map(Some)
    }

    /// The candidates: the unknown branches and the tied parents.
    fn ambiguous(
        &mut self,
        subject: &Subject,
        unknown: Vec<&Possible>,
        tied: Vec<&Possible>,
    ) -> Result<Answer> {
        let without_parent = tied.is_empty();
        let mut candidates = Vec::new();
        for branch in unknown.into_iter().chain(tied) {
            candidates.extend(self.named_candidates(subject, &branch.name, &branch.tips)?);
        }
        // Without a parent, the target is a choice too.
        if without_parent {
            match self.target(subject)? {
                Answer::Base(base) => {
                    candidates.push(candidate(base.refname, Some(base.fork)));
                }
                Answer::Ambiguous(targets) => candidates.extend(targets),
                _ => {}
            }
        }
        Ok(Answer::Ambiguous(candidates))
    }

    /// The only nearest parent. A finished one hands on its own base.
    fn take_parent(
        &mut self,
        subject: &Subject,
        parent: &Possible,
        kinship: Kinship,
    ) -> Result<Answer> {
        let Some(fork) = self.fork(subject.tip, &parent.tips)? else {
            return Ok(Answer::NoCommonHistory);
        };
        match self.finished(&parent.name) {
            Ok(true) => self.past_finished(subject, &parent.name, fork),
            Ok(false) => Ok(match self.parent_ref(subject, &parent.name)? {
                Ok((refname, tip)) => Answer::Base(Base {
                    name: short_name(&refname).to_string(),
                    refname,
                    tip,
                    fork,
                    reason: Reason::Parent(kinship),
                    finished: Vec::new(),
                }),
                Err(candidates) => Answer::Ambiguous(candidates),
            }),
            Err(e) => {
                self.not_judged(&parent.name, &e);
                let candidates = self.named_candidates(subject, &parent.name, &parent.tips)?;
                Ok(Answer::Ambiguous(candidates))
            }
        }
    }

    /// The ref of the parent `name`: its local branch, else the remote one. `Err` holds the
    /// candidates when the remotes do not agree.
    pub(super) fn parent_ref(
        &mut self,
        subject: &Subject,
        name: &str,
    ) -> Result<std::result::Result<(String, Oid), Vec<Candidate>>> {
        let group = self.group(name).cloned().unwrap_or_default();
        if let Some(tip) = group.local {
            return Ok(Ok((format!("{HEADS}{name}"), tip)));
        }
        Ok(
            match self.pick(&group.remotes, subject.remote.as_deref())? {
                Some(Pick::One(branch)) => Ok((remote_refname(&branch), branch.tip)),
                Some(Pick::Diverged(branches)) => Err(self.candidates(subject.tip, &branches)?),
                None => Err(Vec::new()),
            },
        )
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
        Ok(vec![candidate(format!("{HEADS}{name}"), fork)])
    }
}

pub(super) fn nearest_parent(possible: &[Possible]) -> Option<usize> {
    possible
        .iter()
        .filter(|branch| matches!(branch.relation, Relation::Parent(_)))
        .map(|branch| branch.distance)
        .min()
}

/// The parents at the nearest distance. On a tie, the one that R was created from.
fn parents_at<'p>(
    possible: &'p [Possible],
    nearest: Option<usize>,
    created_from: Option<&str>,
) -> Vec<(&'p Possible, Kinship)> {
    let mut parents: Vec<(&Possible, Kinship)> = possible
        .iter()
        .filter(|branch| Some(branch.distance) == nearest)
        .filter_map(|branch| match branch.relation {
            Relation::Parent(kinship) => Some((branch, kinship)),
            Relation::Unknown | Relation::Undecided => None,
        })
        .collect();
    let hinted = |parent: &Possible| Some(parent.name.as_str()) == created_from;
    if parents.len() > 1 && parents.iter().any(|(parent, _)| hinted(parent)) {
        parents.retain(|(parent, _)| hinted(parent));
    }
    parents
}
