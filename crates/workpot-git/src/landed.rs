//! Proves that the work of a ref landed by a rebase or a squash, so that its commits are in no
//! target and its change is. A wrong proof can delete work: without one there is `None`.
//!
//! For each target, the first check that matches wins. Check 1 is reachability, which
//! [`Branches::unlanded`] covers. A patch-id has no line numbers, so the same change in another,
//! identical block of a file matches too: a match of checks 3 and 4 counts only if a simulated
//! merge of the ref into the matched commit gives the tree of that commit.

use crate::branches::{Branches, RemoteBranch};
use crate::repo::Repo;
use crate::sandbox::{PatchId, Sandbox};
use crate::unattended::printable;
use crate::{Oid, Result};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

/// How work landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// Each commit is in the target as a commit of its own.
    Rebased,
    /// The whole change is in the target.
    Squashed,
    /// A lower branch of a stack that was squashed as a whole.
    Stacked,
}

#[derive(Debug, Clone)]
pub struct Proof {
    pub how: How,
    /// The target that has the work.
    pub target: RemoteBranch,
    /// The commit of the target with which all of the work had landed, when it is known.
    pub commit: Option<Oid>,
}

/// Checks refs of one repository against the targets. What it reads of a target is kept, so use
/// one for all refs.
pub struct Checker<'a> {
    repo: &'a Repo,
    branches: &'a Branches,
    sandbox: Sandbox,
    /// Of commits that were asked for. `None` for one without a patch-id.
    patch_ids: HashMap<Oid, Option<PatchId>>,
    /// The commits of a target since a set of merge bases, without merges, newest first.
    ranges: HashMap<(Oid, Vec<Oid>), Rc<Vec<Oid>>>,
}

impl<'a> Checker<'a> {
    /// # Errors
    ///
    /// When the temporary repository for simulated merges cannot be made.
    pub fn new(repo: &'a Repo, branches: &'a Branches) -> Result<Self> {
        let objects = repo.history().commondir().join("objects");
        Ok(Self {
            repo,
            branches,
            sandbox: Sandbox::new(&objects)?,
            patch_ids: HashMap::new(),
            ranges: HashMap::new(),
        })
    }

    /// Whether the unlanded commits of `tip` landed by a rebase or a squash. `None` when nothing
    /// proves it, and when there are no unlanded commits.
    ///
    /// # Errors
    ///
    /// When a check failed and no other target gave a proof.
    pub fn check(&mut self, tip: Oid) -> Result<Option<Proof>> {
        if self.branches.unlanded(self.repo, tip)?.is_empty() {
            return Ok(None);
        }
        let mut failed = None;
        let mut seen = HashSet::new();
        let branches = self.branches;
        for target in &branches.targets {
            if !seen.insert(target.tip) {
                continue;
            }
            match self.against(target, tip) {
                Ok(Some(proof)) => return Ok(Some(proof)),
                Ok(None) => {}
                Err(e) => {
                    let name = printable(&target.name);
                    let reason = printable(&e.to_string());
                    log::warn!("cannot compare {tip} with {name}: {reason}");
                    failed = Some(e);
                }
            }
        }
        match failed {
            Some(e) => Err(e),
            None => Ok(None),
        }
    }

    /// Check 6: `tip` is below one of `uppers` that was squashed, and every path that it changed
    /// has the same content in both. Call it for a ref that [`Self::check`] found nothing for,
    /// with the refs that it did prove.
    ///
    /// # Errors
    ///
    /// When the history cannot be read.
    pub fn stacked(&mut self, tip: Oid, uppers: &[(Oid, Proof)]) -> Result<Option<Proof>> {
        for (upper, proof) in uppers {
            if proof.how != How::Squashed || !self.contains(*upper, tip)? {
                continue;
            }
            if self.same_changes(&proof.target, tip, *upper)? {
                return Ok(Some(Proof {
                    how: How::Stacked,
                    ..proof.clone()
                }));
            }
        }
        Ok(None)
    }

    /// Whether what `open` has of `target`, their merge bases, holds all of the work of
    /// `finished`: a merge of it changes nothing there.
    pub(crate) fn taken_has_work(&self, target: Oid, open: Oid, finished: Oid) -> Result<bool> {
        self.confirmed(finished, &self.merge_bases(target, open)?)
            .map(|found| found.is_some())
    }

    fn contains(&self, upper: Oid, tip: Oid) -> Result<bool> {
        Ok(upper == tip || self.repo.history().graph_descendant_of(upper, tip)?)
    }

    /// Whether what `tip` changed since it left the target is the same in `upper`.
    fn same_changes(&mut self, target: &RemoteBranch, tip: Oid, upper: Oid) -> Result<bool> {
        let bases = self.merge_bases(target.tip, tip)?;
        if bases.is_empty() || self.nothing_changed(&bases, tip)? {
            return Ok(false);
        }
        let history = self.repo.history();
        let lower_tree = history.find_commit(tip)?.tree()?;
        let upper_tree = history.find_commit(upper)?.tree()?;
        for base in bases {
            for path in self.sandbox.changed_paths(base, tip)? {
                if entry(&lower_tree, &path)? != entry(&upper_tree, &path)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// Checks 2 to 5 against one target.
    fn against(&mut self, target: &RemoteBranch, tip: Oid) -> Result<Option<Proof>> {
        let bases = self.merge_bases(target.tip, tip)?;
        // Without a common history there is nothing to compare with.
        if bases.is_empty() || self.nothing_changed(&bases, tip)? {
            return Ok(None);
        }
        let proof = |how, commit| Proof {
            how,
            target: target.clone(),
            commit,
        };
        let range = self.range(target.tip, &bases)?;
        if let Some(commit) = self.rebased(target.tip, tip, &range)? {
            return Ok(Some(proof(How::Rebased, Some(commit))));
        }
        if let [base] = bases[..]
            && let Some(commit) = self.squashed(base, tip, &range)?
        {
            return Ok(Some(proof(How::Squashed, Some(commit))));
        }
        if self.merges_into(target.tip, tip)? {
            return Ok(Some(proof(How::Squashed, None)));
        }
        Ok(None)
    }

    /// Empty when the two have no common history.
    fn merge_bases(&self, one: Oid, other: Oid) -> Result<Vec<Oid>> {
        match self.repo.history().merge_bases(one, other) {
            Ok(bases) => {
                let mut bases = bases.to_vec();
                bases.sort_unstable();
                Ok(bases)
            }
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    /// Check 2: no difference to a merge base, such as for work and its revert.
    fn nothing_changed(&self, bases: &[Oid], tip: Oid) -> Result<bool> {
        let history = self.repo.history();
        let tree = history.find_commit(tip)?.tree_id();
        for base in bases {
            if history.find_commit(*base)?.tree_id() == tree {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The commits that are reachable from `from` but from none of `hidden`, newest first.
    fn walk(&self, from: Oid, hidden: &[Oid]) -> Result<Vec<Oid>> {
        let mut walk = self.repo.history().revwalk()?;
        walk.set_sorting(git2::Sort::TOPOLOGICAL)?;
        walk.push(from)?;
        for commit in hidden {
            walk.hide(*commit)?;
        }
        Ok(walk.collect::<std::result::Result<_, _>>()?)
    }

    fn is_merge(&self, commit: Oid) -> Result<bool> {
        Ok(self.repo.history().find_commit(commit)?.parent_count() > 1)
    }

    fn range(&mut self, target: Oid, bases: &[Oid]) -> Result<Rc<Vec<Oid>>> {
        let key = (target, bases.to_vec());
        if let Some(range) = self.ranges.get(&key) {
            return Ok(Rc::clone(range));
        }
        let mut range = Vec::new();
        for commit in self.walk(target, bases)? {
            if !self.is_merge(commit)? {
                range.push(commit);
            }
        }
        let range = Rc::new(range);
        self.ranges.insert(key, Rc::clone(&range));
        Ok(range)
    }

    /// Fill the cache for these commits.
    fn read_patch_ids(&mut self, commits: &[Oid]) -> Result<()> {
        let missing: Vec<Oid> = commits
            .iter()
            .filter(|commit| !self.patch_ids.contains_key(*commit))
            .copied()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let found = self.sandbox.patch_ids_of(&missing)?;
        self.patch_ids
            .extend(missing.into_iter().map(|commit| (commit, None)));
        self.patch_ids
            .extend(found.into_iter().map(|(id, commit)| (commit, Some(id))));
        Ok(())
    }

    fn patch_id(&self, commit: Oid) -> Option<&PatchId> {
        self.patch_ids.get(&commit).and_then(Option::as_ref)
    }

    /// Check 3: no merge commit, and each commit is in the range. Gives the commit of the target
    /// with which the last one of them landed.
    fn rebased(&mut self, target: Oid, tip: Oid, range: &[Oid]) -> Result<Option<Oid>> {
        let own = self.walk(tip, &[target])?;
        for commit in &own {
            if self.is_merge(*commit)? {
                return Ok(None);
            }
        }
        self.read_patch_ids(&own)?;
        self.read_patch_ids(range)?;
        // An empty commit, for example, has no patch-id: nothing shows that it landed.
        let ids = own.iter().map(|commit| self.patch_id(*commit));
        let Some(wanted) = ids.collect::<Option<HashSet<_>>>() else {
            return Ok(None);
        };
        let mut found = HashSet::new();
        let mut candidates = Vec::new();
        for commit in range.iter().rev() {
            let Some(id) = self.patch_id(*commit).filter(|id| wanted.contains(id)) else {
                continue;
            };
            found.insert(id);
            if found.len() == wanted.len() {
                candidates.push(*commit);
            }
        }
        self.confirmed(tip, &candidates)
    }

    /// Check 4: one commit of the range has the whole change.
    fn squashed(&mut self, base: Oid, tip: Oid, range: &[Oid]) -> Result<Option<Oid>> {
        let Some(whole) = self.sandbox.patch_id_between(base, tip)? else {
            return Ok(None);
        };
        self.read_patch_ids(range)?;
        let candidates: Vec<Oid> = range
            .iter()
            .rev()
            .filter(|commit| self.patch_id(**commit) == Some(&whole))
            .copied()
            .collect();
        self.confirmed(tip, &candidates)
    }

    /// The first candidate that really has the work of `tip`.
    fn confirmed(&self, tip: Oid, candidates: &[Oid]) -> Result<Option<Oid>> {
        for commit in candidates {
            // A target can hold a history that has nothing in common with `tip`.
            if !self.merge_bases(*commit, tip)?.is_empty() && self.merges_into(*commit, tip)? {
                return Ok(Some(*commit));
            }
        }
        Ok(None)
    }

    /// Whether a merge of `tip` into `commit` changes nothing there. Check 5 for a target.
    fn merges_into(&self, commit: Oid, tip: Oid) -> Result<bool> {
        let tree = self.repo.history().find_commit(commit)?.tree_id();
        Ok(self.sandbox.merge_tree(commit, tip)? == Some(tree))
    }
}

/// What a tree has at a path: the object and its mode. `None` when the path is not there.
fn entry(tree: &git2::Tree<'_>, path: &Path) -> Result<Option<(Oid, i32)>> {
    match tree.get_path(path) {
        Ok(entry) => Ok(Some((entry.id(), entry.filemode()))),
        Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
