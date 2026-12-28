//! What the rules ask of the history: the first-parent chain and the unlanded commits of a ref,
//! and the fork commit.

use super::Finder;
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

impl Finder<'_> {
    /// The commits that `tip` reaches and no target does.
    pub(super) fn unlanded(&mut self, tip: Oid) -> Result<Rc<HashSet<Oid>>> {
        if let Some(known) = self.unlanded.get(&tip) {
            return Ok(Rc::clone(known));
        }
        let commits = self.branches.unlanded(self.repo, tip)?;
        let commits = Rc::new(commits.into_iter().collect::<HashSet<_>>());
        self.unlanded.insert(tip, Rc::clone(&commits));
        Ok(commits)
    }

    /// `tip` and its first parents, newest first.
    pub(super) fn first_parents(&self, tip: Oid) -> Result<Vec<Oid>> {
        let mut chain = vec![tip];
        let mut next = tip;
        while let Some(parent) = self.repo.history().find_commit(next)?.parent_ids().next() {
            chain.push(parent);
            next = parent;
        }
        Ok(chain)
    }

    /// As [`Self::first_parents`], up to the first commit of `seen`, without it.
    pub(super) fn first_parents_until(&self, tip: Oid, seen: &HashSet<Oid>) -> Result<Vec<Oid>> {
        let mut chain = Vec::new();
        let mut next = Some(tip);
        while let Some(id) = next.filter(|id| !seen.contains(id)) {
            chain.push(id);
            next = self.repo.history().find_commit(id)?.parent_ids().next();
        }
        Ok(chain)
    }

    /// The first-parent chain of `tip`, to ask whether a commit is on it.
    pub(super) fn chain(&mut self, tip: Oid) -> Result<Rc<HashSet<Oid>>> {
        if let Some(known) = self.chains.get(&tip) {
            return Ok(Rc::clone(known));
        }
        let chain = Rc::new(self.first_parents(tip)?.into_iter().collect::<HashSet<_>>());
        self.chains.insert(tip, Rc::clone(&chain));
        Ok(chain)
    }

    /// Whether `tip` is `commit` or has it in its history.
    pub(super) fn contains(&self, tip: Oid, commit: Oid) -> Result<bool> {
        Ok(tip == commit || self.repo.history().graph_descendant_of(tip, commit)?)
    }

    /// The tips that no other one contains.
    pub(super) fn uncovered(&self, tips: &[Oid]) -> Result<Vec<Oid>> {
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

    /// The last commit of R that the branch with `tips` has too. With several merge bases, the
    /// one that leaves the fewest unlanded commits after it, then the fewest commits.
    pub(super) fn fork(&mut self, tip: Oid, tips: &[Oid]) -> Result<Option<Oid>> {
        let bases = self.merge_bases(tip, tips)?;
        if let [base] = bases[..] {
            return Ok(Some(base));
        }
        let mut best = None;
        for base in bases {
            let left = self.branches.walk_unlanded(self.repo, tip, Some(base))?;
            let after = self.repo.history().graph_ahead_behind(tip, base)?.0;
            let key = (left.len(), after, base);
            if best.is_none_or(|best| key < best) {
                best = Some(key);
            }
        }
        Ok(best.map(|(_, _, base)| base))
    }

    /// The merge bases of `tip` with each of `others`, each one once.
    fn merge_bases(&self, tip: Oid, others: &[Oid]) -> Result<Vec<Oid>> {
        let history = self.repo.history();
        let mut bases = Vec::new();
        for other in others {
            match history.merge_bases(*other, tip) {
                Ok(found) => bases.extend(found.iter().copied()),
                Err(e) if e.code() == git2::ErrorCode::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        bases.sort_unstable();
        bases.dedup();
        Ok(bases)
    }
}
