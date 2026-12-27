//! Rule 5.1: a possible parent has unlanded commits of the first-parent chain of R on its own
//! one. A leftover sibling that only started at the same commit shares none, and a branch that R,
//! or that R's branch, only merged shares none there. Rule 5.2 says of each the direction between
//! it and R. [`Finder::parent`] takes them on to rule 5.3, the nearest parent.

use super::nearest::{Chosen, nearest_parent};
use super::reflogs::Tips;
use super::{Finder, Reason, Subject};
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// R, as far as the rules for parents need it.
struct Own {
    tip: Oid,
    name: Option<String>,
    unlanded: Rc<HashSet<Oid>>,
    /// The unlanded commits of the first-parent chain.
    chain: Vec<Oid>,
}

/// What rule 5.2 says of a possible parent.
#[derive(Clone)]
pub(super) enum Relation {
    Parent(Reason),
    Unknown,
    /// It neither contains R nor is contained: whether it is finished says.
    Undecided,
}

/// A possible parent that is not ruled out.
pub(super) struct Possible {
    pub(super) name: String,
    /// The tips that count, the earlier ones too.
    pub(super) tips: Vec<Oid>,
    /// Unlanded commits of R that the branch does not have.
    pub(super) distance: usize,
    pub(super) relation: Relation,
    /// A tip of the branch is on the first-parent chain of R.
    on_chain: bool,
}

impl Finder<'_> {
    /// The parent of R. `passed` are finished branches that led here: none of them is one.
    pub(super) fn parent(&mut self, subject: &Subject, passed: &[String]) -> Result<Chosen> {
        let unlanded = self.unlanded(subject.tip)?;
        // Without work of its own, R shares no unlanded commit with any branch.
        if unlanded.is_empty() {
            return Ok(Chosen::Nothing);
        }
        let mut chain = self.first_parents(subject.tip)?;
        chain.truncate(
            chain
                .iter()
                .position(|commit| !unlanded.contains(commit))
                .unwrap_or(chain.len()),
        );
        let own = Own {
            tip: subject.tip,
            name: subject.name.clone(),
            chain,
            unlanded,
        };
        // A branch that could not be read might be the nearest parent.
        self.unjudged.extend(self.branches.skipped.iter().cloned());
        let mut possible = self.possible(&own, passed);
        // One that R contains only through a merge is a joined base, not the source.
        possible.retain(|branch| {
            branch.on_chain || !matches!(branch.relation, Relation::Parent(Reason::Contained))
        });
        self.apply_finished(&own, &mut possible);
        self.nearest(subject, &possible)
    }

    /// Rule 5.1, and what rule 5.2 says of what it finds.
    fn possible(&mut self, own: &Own, passed: &[String]) -> Vec<Possible> {
        let names: Vec<String> = self
            .groups
            .keys()
            .filter(|name| {
                !self.branches.is_protected(name)
                    && !passed.contains(name)
                    && own.name.as_ref() != Some(*name)
            })
            .cloned()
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
        let all: Vec<Oid> = tips.all().collect();
        let mut shared = HashSet::new();
        let mut on_both = false;
        for tip in &all {
            let unlanded = self.unlanded(*tip)?;
            shared.extend(unlanded.intersection(&own.unlanded).copied());
            if !shared.is_empty() && !on_both {
                let theirs = self.chain(*tip)?;
                on_both = own.chain.iter().any(|commit| theirs.contains(commit));
            }
        }
        if !on_both {
            return Ok(None);
        }
        let Some(relation) = self.direction(own, name, &tips)? else {
            return Ok(None);
        };
        Ok(Some(Possible {
            on_chain: all.iter().any(|tip| own.chain.contains(tip)),
            name: name.to_string(),
            distance: own.unlanded.len() - shared.len(),
            tips: all,
            relation,
        }))
    }

    /// Rule 5.2: the direction between R and a possible parent C. The first rule that matches
    /// wins. `None` when `name` is not a parent.
    fn direction(&mut self, own: &Own, name: &str, tips: &Tips) -> Result<Option<Relation>> {
        // C was created from R: not a parent. This also covers a backup made with
        // `git branch backup` or `git branch -c`.
        if let Some(r) = &own.name {
            let log = self.branch_reflog(name)?;
            if log.created_from(r) || log.copied_from.as_ref() == Some(r) {
                return Ok(None);
            }
        }
        // C contains R: C is built on R, or equal to it. Not a parent.
        let mut containing = 0;
        for tip in &tips.current {
            containing += usize::from(self.contains(*tip, own.tip)?);
        }
        if containing > 0 && containing == tips.current.len() {
            return Ok(None);
        }
        // When only some of its tips contain R, they disagree: unknown.
        let mut contained_it = containing > 0;
        for tip in &tips.earlier {
            contained_it |= self.contains(*tip, own.tip)?;
        }
        if contained_it {
            return Ok(Some(Relation::Unknown));
        }
        // R contains C: parent.
        Ok(Some(if tips.all().any(|tip| own.unlanded.contains(&tip)) {
            Relation::Parent(Reason::Contained)
        } else {
            Relation::Undecided
        }))
    }

    /// C is finished and R is not: parent. Otherwise the relation is unknown. Only those that can
    /// change the answer are checked, as the check is slow.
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
                // R is only asked about when a finished C turns up.
                Ok(true) if !*own_finished.get_or_insert_with(|| self.is_landed(own)) => {
                    branch.relation = Relation::Parent(Reason::Finished);
                    nearest = nearest.or(Some(branch.distance));
                }
                Ok(_) => {}
                Err(e) => self.not_judged(&branch.name, &e),
            }
        }
    }

    /// Whether the work of R landed. When that cannot be told, it counts as landed, so that a
    /// finished branch makes no parent.
    fn is_landed(&mut self, own: &Own) -> bool {
        self.proof(own.tip).map_or_else(
            |e| {
                self.not_judged("the ref itself", &e);
                true
            },
            |proof| proof.is_some(),
        )
    }
}
