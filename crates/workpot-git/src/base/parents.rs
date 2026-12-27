//! Rule 4: the branches that can be the parent of R. [`Finder::parent`] takes them through
//! rule 5, the direction, and rule 6, the nearest parent.

use super::direction::set_aside_merged;
use super::{Answer, Finder, Kinship, Subject};
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// R, as far as the rules for parents need it.
pub(super) struct Own {
    pub(super) tip: Oid,
    pub(super) name: Option<String>,
    pub(super) created_from: Option<String>,
    pub(super) unlanded: Rc<HashSet<Oid>>,
    /// The unlanded commits of the first-parent chain.
    pub(super) chain: Vec<Oid>,
}

impl Own {
    pub(super) fn was_created_from(&self, name: &str) -> bool {
        self.created_from.as_deref() == Some(name)
    }
}

/// What rule 5 says of a possible parent.
#[derive(Clone, Copy)]
pub(super) enum Relation {
    Parent(Kinship),
    Unknown,
    /// Rules 5.1 to 5.3 do not say: rule 5.4 will.
    Undecided,
}

/// A possible parent that rules 5.1 and 5.2 did not rule out.
pub(super) struct Possible {
    pub(super) name: String,
    /// The tips that count, the earlier ones too.
    pub(super) tips: Vec<Oid>,
    /// Unlanded commits of R that the branch does not have.
    pub(super) distance: usize,
    pub(super) relation: Relation,
    /// A tip of the branch is on the first-parent chain of R.
    pub(super) on_chain: bool,
}

impl Finder<'_> {
    /// `None` when no branch is a parent or could be one.
    pub(super) fn parent(&mut self, subject: &Subject) -> Result<Option<Answer>> {
        let unlanded = self.unlanded(subject.tip)?;
        // Without work of its own, R shares no unlanded commit with any branch.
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
        // A branch that could not be read might be the nearest parent.
        self.unjudged.extend(self.branches.skipped.iter().cloned());
        let mut possible = self.possible(&own);
        set_aside_merged(&mut possible, own.created_from.as_deref());
        self.apply_finished(&own, &mut possible);
        self.nearest(subject, &possible, own.created_from.as_deref())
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
    fn possible(&mut self, own: &Own) -> Vec<Possible> {
        let names: Vec<String> = self
            .groups
            .iter()
            .map(|(name, _)| name.clone())
            .filter(|name| !self.passed.contains(name) && own.name.as_ref() != Some(name))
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

    /// Rule 4: a possible parent has unlanded commits that are also on the first-parent chain of
    /// R, or R was created from it and shares any unlanded commit. A leftover sibling that only
    /// started at the same commit shares none. A branch that was merged into R shares some, but
    /// not on the first-parent chain.
    fn judge_parent(&mut self, own: &Own, name: &str) -> Result<Option<Possible>> {
        let tips = self.counted_tips(name)?;
        let all: Vec<Oid> = tips.current.iter().chain(&tips.earlier).copied().collect();
        let mut shared = HashSet::new();
        for tip in &all {
            let unlanded = self.unlanded(*tip)?;
            shared.extend(unlanded.intersection(&own.unlanded).copied());
        }
        let on_chain = own.chain.iter().any(|commit| shared.contains(commit));
        if !(on_chain || own.was_created_from(name) && !shared.is_empty()) {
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
}
