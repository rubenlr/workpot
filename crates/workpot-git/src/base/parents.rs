//! Rules 4 to 6: the branches that can be the parent of R, and the nearest one.

use super::targets::Pick;
use super::{
    Answer, Base, Finder, Kinship, Reason, Subject, candidate, remote_refname, short_name,
};
use crate::branches::Skipped;
use crate::refs::HEADS;
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// R, as far as the rules for parents need it.
struct Own {
    tip: Oid,
    name: Option<String>,
    created_from: Option<String>,
    unlanded: Rc<HashSet<Oid>>,
    /// The unlanded commits of the first-parent chain.
    chain: Vec<Oid>,
}

#[derive(Clone, Copy)]
enum Relation {
    Parent(Kinship),
    Unknown,
    /// Rules 5.1 to 5.3 do not say: rule 5.4 will.
    Undecided,
}

struct Possible {
    name: String,
    /// The tips that count, the earlier ones too.
    tips: Vec<Oid>,
    /// Unlanded commits of R that the branch does not have.
    distance: usize,
    relation: Relation,
    /// A tip of the branch is on the first-parent chain of R.
    on_chain: bool,
}

impl Finder<'_> {
    /// `None` when no branch is a parent or could be one.
    pub(super) fn parent(
        &mut self,
        subject: &Subject,
        passed: &mut Vec<String>,
    ) -> Result<Option<Answer>> {
        let unlanded = self.unlanded(subject.tip)?;
        if unlanded.is_empty() {
            return Ok(None);
        }
        let own = Own {
            tip: subject.tip,
            name: subject.name.clone(),
            created_from: self.created_from(subject)?,
            chain: self.first_parents(subject.tip, &unlanded)?,
            unlanded,
        };
        for skipped in &self.branches.skipped {
            self.unjudged.push(Skipped {
                name: skipped.name.clone(),
                reason: skipped.reason.clone(),
            });
        }
        let mut possible = self.possible(&own, passed);
        set_aside_merged(&mut possible, own.created_from.as_deref());
        self.apply_finished(&own, &mut possible);
        let nearest = nearest_parent(&possible);
        let unknown: Vec<&Possible> = possible
            .iter()
            .filter(|branch| {
                matches!(branch.relation, Relation::Unknown)
                    && nearest.is_none_or(|nearest| branch.distance < nearest)
            })
            .collect();
        let mut parents: Vec<(&Possible, Kinship)> = possible
            .iter()
            .filter(|branch| Some(branch.distance) == nearest)
            .filter_map(|branch| match branch.relation {
                Relation::Parent(kinship) => Some((branch, kinship)),
                Relation::Unknown | Relation::Undecided => None,
            })
            .collect();
        // A tie: the one that R was created from.
        let hinted = own.created_from.as_deref();
        if parents.len() > 1 && parents.iter().any(|(p, _)| Some(p.name.as_str()) == hinted) {
            parents.retain(|(parent, _)| Some(parent.name.as_str()) == hinted);
        }
        if unknown.is_empty() && self.unjudged.is_empty() {
            match parents[..] {
                [] => return Ok(None),
                [(parent, kinship)] => {
                    return self.take_parent(subject, parent, kinship, passed).map(Some);
                }
                _ => {}
            }
        }
        let mut candidates = Vec::new();
        let tied = parents.iter().map(|(parent, _)| *parent);
        for branch in unknown.into_iter().chain(tied) {
            candidates.extend(self.named_candidates(subject, &branch.name, &branch.tips)?);
        }
        // Without a parent, the target is a choice too.
        if parents.is_empty() {
            match self.target(subject)? {
                Answer::Base(base) => {
                    candidates.push(candidate(base.refname, Some(base.fork)));
                }
                Answer::Ambiguous(targets) => candidates.extend(targets),
                _ => {}
            }
        }
        Ok(Some(Answer::Ambiguous(candidates)))
    }

    fn first_parents(&self, tip: Oid, unlanded: &HashSet<Oid>) -> Result<Vec<Oid>> {
        let mut chain = Vec::new();
        let mut next = Some(tip);
        while let Some(commit) = next.filter(|commit| unlanded.contains(commit)) {
            chain.push(commit);
            next = self.repo.history().find_commit(commit)?.parent_ids().next();
        }
        Ok(chain)
    }

    /// Rule 4, and rules 5.1 to 5.3 for what it finds.
    fn possible(&mut self, own: &Own, passed: &[String]) -> Vec<Possible> {
        let names: Vec<String> = self
            .groups
            .iter()
            .map(|(name, _)| name.clone())
            .filter(|name| !passed.contains(name) && own.name.as_ref() != Some(name))
            .collect();
        let mut possible = Vec::new();
        for name in names {
            match self.judge_parent(own, &name) {
                Ok(found) => possible.extend(found),
                // It might be the nearest one.
                Err(e) => {
                    self.not_judged(&name, &e);
                    possible.push(Possible {
                        name,
                        tips: Vec::new(),
                        distance: 0,
                        relation: Relation::Unknown,
                        on_chain: false,
                    });
                }
            }
        }
        possible
    }

    fn judge_parent(&mut self, own: &Own, name: &str) -> Result<Option<Possible>> {
        let tips = self.counted_tips(name)?;
        let all: Vec<Oid> = tips.current.iter().chain(&tips.earlier).copied().collect();
        let mut shared = HashSet::new();
        for tip in &all {
            let unlanded = self.unlanded(*tip)?;
            shared.extend(unlanded.intersection(&own.unlanded).copied());
        }
        let created_here = own.created_from.as_deref() == Some(name);
        let on_chain = own.chain.iter().any(|commit| shared.contains(commit));
        if !(on_chain || created_here && !shared.is_empty()) {
            return Ok(None);
        }
        // 5.1
        if own.name.is_some() && self.created_from_of(name)? == own.name {
            return Ok(None);
        }
        // 5.2
        let mut containing = 0;
        for tip in &tips.current {
            containing += usize::from(self.contains(*tip, own.tip)?);
        }
        if containing > 0 && containing == tips.current.len() {
            return Ok(None);
        }
        let mut contained_it = containing > 0;
        for tip in &tips.earlier {
            contained_it |= self.contains(*tip, own.tip)?;
        }
        let relation = if contained_it {
            Relation::Unknown
        // 5.3
        } else if created_here {
            Relation::Parent(Kinship::CreatedFrom)
        } else if all.iter().any(|tip| own.unlanded.contains(tip)) {
            Relation::Parent(Kinship::Contained)
        } else {
            Relation::Undecided
        };
        Ok(Some(Possible {
            on_chain: all.iter().any(|tip| own.chain.contains(tip)),
            name: name.to_string(),
            distance: own.unlanded.len() - shared.len(),
            tips: all,
            relation,
        }))
    }

    /// Rule 5.4, for those that can change the answer.
    fn apply_finished(&mut self, own: &Own, possible: &mut [Possible]) {
        possible.sort_by_key(|branch| branch.distance);
        let mut nearest = nearest_parent(possible);
        let mut own_finished = None;
        for branch in possible {
            if !matches!(branch.relation, Relation::Undecided) {
                continue;
            }
            branch.relation = Relation::Unknown;
            if nearest.is_some_and(|nearest| branch.distance > nearest) {
                continue;
            }
            match self.finished(&branch.name) {
                Ok(true) => {
                    let own_finished = *own_finished.get_or_insert_with(|| {
                        self.proof(own.tip).map_or_else(
                            |e| {
                                self.not_judged("the ref itself", &e);
                                true
                            },
                            |proof| proof.is_some(),
                        )
                    });
                    if !own_finished {
                        branch.relation = Relation::Parent(Kinship::Finished);
                        nearest = nearest.or(Some(branch.distance));
                    }
                }
                Ok(false) => {}
                Err(e) => self.not_judged(&branch.name, &e),
            }
        }
    }

    /// The only nearest parent. A finished one hands on its own base.
    fn take_parent(
        &mut self,
        subject: &Subject,
        parent: &Possible,
        kinship: Kinship,
        passed: &mut Vec<String>,
    ) -> Result<Answer> {
        let Some(fork) = self.fork(subject.tip, &parent.tips)? else {
            return Ok(Answer::NoCommonHistory);
        };
        match self.finished(&parent.name) {
            Ok(true) => return self.past_finished(&parent.name, fork, passed),
            Ok(false) => {}
            Err(e) => {
                self.not_judged(&parent.name, &e);
                let candidates = self.named_candidates(subject, &parent.name, &parent.tips)?;
                return Ok(Answer::Ambiguous(candidates));
            }
        }
        let group = self.group(&parent.name).cloned().unwrap_or_default();
        let (refname, tip) = if let Some(tip) = group.local {
            (format!("{HEADS}{}", parent.name), tip)
        } else {
            match self.pick(&group.remotes, subject.remote.as_deref())? {
                Some(Pick::One(branch)) => (remote_refname(&branch), branch.tip),
                Some(Pick::Diverged(branches)) => {
                    return Ok(Answer::Ambiguous(self.candidates(subject.tip, &branches)?));
                }
                None => return Ok(Answer::Ambiguous(Vec::new())),
            }
        };
        Ok(Answer::Base(Base {
            name: short_name(&refname).to_string(),
            refname,
            tip,
            fork,
            reason: Reason::Parent(kinship),
            finished: Vec::new(),
        }))
    }

    /// The local branch, else every remote one.
    fn named_candidates(
        &mut self,
        subject: &Subject,
        name: &str,
        tips: &[Oid],
    ) -> Result<Vec<super::Candidate>> {
        let group = self.group(name).cloned().unwrap_or_default();
        if group.local.is_none() {
            return self.candidates(subject.tip, &group.remotes);
        }
        let fork = self.fork(subject.tip, tips)?;
        Ok(vec![candidate(format!("{HEADS}{name}"), fork)])
    }
}

/// A branch that R contains only through a merge can be one that was merged into R: what it has of
/// the first-parent chain, it can have from a branch below. When R was created from a branch on
/// the chain, it is that; with only another parent on the chain, the reflog is missing that would
/// tell the two apart.
fn set_aside_merged(possible: &mut Vec<Possible>, created_from: Option<&str>) {
    let merged = |branch: &Possible| {
        !branch.on_chain && matches!(branch.relation, Relation::Parent(Kinship::Contained))
    };
    let below: Vec<&Possible> = possible
        .iter()
        .filter(|branch| branch.on_chain && matches!(branch.relation, Relation::Parent(_)))
        .collect();
    if below.is_empty() {
        return;
    }
    if below
        .iter()
        .any(|branch| Some(branch.name.as_str()) == created_from)
    {
        possible.retain(|branch| !merged(branch));
        return;
    }
    for branch in possible.iter_mut().filter(|branch| merged(branch)) {
        branch.relation = Relation::Unknown;
    }
}

fn nearest_parent(possible: &[Possible]) -> Option<usize> {
    possible
        .iter()
        .filter(|branch| matches!(branch.relation, Relation::Parent(_)))
        .map(|branch| branch.distance)
        .min()
}
