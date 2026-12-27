//! Rule 5.1: a possible parent has unlanded commits of the first-parent chain of R on its own
//! one. A leftover sibling that only started at the same commit shares none, and a branch that R,
//! or that R's branch, only merged shares none there. [`Finder::parent`] takes them through rule
//! 5.2, the direction, and rule 5.3, the nearest parent.

use super::nearest::Chosen;
use super::{Finder, Reason, Subject};
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// R, as far as the rules for parents need it.
pub(super) struct Own {
    pub(super) tip: Oid,
    pub(super) name: Option<String>,
    pub(super) unlanded: Rc<HashSet<Oid>>,
    /// The unlanded commits of the first-parent chain.
    pub(super) chain: Vec<Oid>,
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
    pub(super) on_chain: bool,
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
        let all: Vec<Oid> = tips.current.iter().chain(&tips.earlier).copied().collect();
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
}
