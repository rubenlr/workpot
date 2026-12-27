//! Rule 5.2: the direction between R and a possible parent C. The first rule that matches wins.

use super::nearest::nearest_parent;
use super::parents::{Own, Possible, Relation};
use super::reflogs::Tips;
use super::{Finder, Reason};
use crate::Result;

impl Finder<'_> {
    /// `None` when `name` is not a parent.
    pub(super) fn direction(
        &mut self,
        own: &Own,
        name: &str,
        tips: &Tips,
    ) -> Result<Option<Relation>> {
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
        let mut all = tips.current.iter().chain(&tips.earlier);
        Ok(Some(if all.any(|tip| own.unlanded.contains(tip)) {
            Relation::Parent(Reason::Contained)
        } else {
            Relation::Undecided
        }))
    }

    /// C is finished and R is not: parent. Otherwise the relation is unknown. Only those that can
    /// change the answer are checked, as the check is slow.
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
