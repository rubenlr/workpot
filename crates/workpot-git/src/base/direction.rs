//! Rule 5: the direction between R and a possible parent C. The first rule that matches wins.

use super::nearest::nearest_parent;
use super::parents::{Own, Possible, Relation};
use super::reflogs::Tips;
use super::{Finder, Kinship};
use crate::Result;

impl Finder<'_> {
    /// Rules 5.1 to 5.3 for the branch `name`. `None` when it is not a parent.
    pub(super) fn direction(
        &mut self,
        own: &Own,
        name: &str,
        tips: &Tips,
    ) -> Result<Option<Relation>> {
        // 5.1: C was created from R: not a parent. This also covers a backup made with
        // `git branch backup`.
        if own.name.is_some() && self.created_from_of(name)? == own.name {
            return Ok(None);
        }
        // 5.2: C contains R: C is built on R, or equal to it. Not a parent.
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
        // 5.3: R was created from C, or R contains C: parent.
        let mut all = tips.current.iter().chain(&tips.earlier);
        Ok(Some(if own.was_created_from(name) {
            Relation::Parent(Kinship::CreatedFrom)
        } else if all.any(|tip| own.unlanded.contains(tip)) {
            Relation::Parent(Kinship::Contained)
        } else {
            Relation::Undecided
        }))
    }

    /// Rule 5.4: C is finished and R is not: parent. Rule 5.5: otherwise the relation is unknown.
    /// Only those that can change the answer are checked, as the check is slow.
    pub(super) fn apply_finished(&mut self, own: &Own, possible: &mut [Possible]) {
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
                    branch.relation = Relation::Parent(Kinship::Finished);
                    nearest = nearest.or(Some(branch.distance));
                }
                Ok(_) => {}
                Err(e) => self.not_judged(&branch.name, &e),
            }
        }
    }

    /// Whether the work of R landed. When that cannot be told, it counts as landed, so that rule
    /// 5.4 makes no parent.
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

/// Rule 4: a branch that was merged into R does not count.
///
/// A branch that R contains only through a merge can be one that was merged into R: what it has of
/// the first-parent chain, it can have from a branch below. When R was created from a branch on
/// the chain, it is that; with only another parent on the chain, the reflog is missing that would
/// tell the two apart.
pub(super) fn set_aside_merged(possible: &mut Vec<Possible>, created_from: Option<&str>) {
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
