//! Whether a branch is finished, as `leftovers` finds it: merged, squashed or stacked.

use super::Finder;
use crate::Result;
use crate::landed::{Checker, Proof};
use crate::{Oid, leftovers};

impl<'a> Finder<'a> {
    /// Every tip that no other tip of the branch contains has landed. A local branch without
    /// unlanded commits is finished when `leftovers` calls it `merged`, and not when it is `new`;
    /// one that is only on remotes is never finished then.
    pub(super) fn finished(&mut self, name: &str) -> Result<bool> {
        if let Some(known) = self.finished.get(name) {
            return Ok(*known);
        }
        let tips = self.counted_tips(name)?.current;
        let heads = self.uncovered(&tips)?;
        let mut finished = !heads.is_empty();
        for tip in heads {
            if !self.tip_finished(name, tip)? {
                finished = false;
                break;
            }
        }
        self.finished.insert(name.to_string(), finished);
        Ok(finished)
    }

    fn tip_finished(&mut self, name: &str, tip: Oid) -> Result<bool> {
        if !self.unlanded(tip)?.is_empty() {
            return Ok(self.proof(tip)?.is_some());
        }
        // A remote branch without unlanded commits has no reflog that shows work of its own:
        // it can as well be new, so a base that was named stays.
        let Some(branch) = self.local_branch(name) else {
            return Ok(false);
        };
        let label = leftovers::judge(self.repo, self.branches, branch)?.label;
        Ok(label.is_finished())
    }

    /// The tips that no other one contains.
    fn uncovered(&self, tips: &[Oid]) -> Result<Vec<Oid>> {
        let mut heads = Vec::new();
        for tip in tips {
            let mut covered = false;
            for other in tips {
                covered |= other != tip && self.contains(*other, *tip)?;
            }
            if !covered {
                heads.push(*tip);
            }
        }
        Ok(heads)
    }

    /// How the unlanded commits of `tip` landed, also as a lower part of a squashed stack.
    pub(super) fn proof(&mut self, tip: Oid) -> Result<Option<Proof>> {
        if let Some(known) = self.proofs.get(&tip) {
            return Ok(known.clone());
        }
        let mut proof = self.checker()?.check(tip)?;
        if proof.is_none() && !self.unlanded(tip)?.is_empty() {
            // Only a branch above it can have taken it along.
            let mut uppers = Vec::new();
            for upper in self.tips_above(tip)? {
                if let Some(proof) = self.checker()?.check(upper)? {
                    uppers.push((upper, proof));
                }
            }
            proof = self.checker()?.stacked(tip, &uppers)?;
        }
        self.proofs.insert(tip, proof.clone());
        Ok(proof)
    }

    fn tips_above(&mut self, tip: Oid) -> Result<Vec<Oid>> {
        let tips: Vec<Oid> = self
            .groups
            .iter()
            .filter(|(name, _)| !self.branches.is_protected(name))
            .flat_map(|(_, group)| {
                let remotes = group.remotes.iter().map(|branch| branch.tip);
                group.local.into_iter().chain(remotes)
            })
            .collect();
        let mut above = Vec::new();
        for upper in tips {
            if upper != tip && !above.contains(&upper) && self.unlanded(upper)?.contains(&tip) {
                above.push(upper);
            }
        }
        Ok(above)
    }

    /// Made on the first use: most answers need none.
    fn checker(&mut self) -> Result<&mut Checker<'a>> {
        Ok(match &mut self.checker {
            Some(checker) => checker,
            slot => slot.insert(Checker::new(self.repo, self.branches)?),
        })
    }
}
