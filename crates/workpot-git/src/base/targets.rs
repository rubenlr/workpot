//! Rule 5.4: without a parent, the source is the target that R left last: the one with the fewest
//! commits on the first-parent chain of R that it does not have. On a tie, the default branch.

use super::names::{Pick, preferred_remotes};
use super::nearest::Chosen;
use super::{Finder, Reason, Subject};
use crate::branches::RemoteBranch;
use crate::{Oid, Result};
use std::collections::BTreeMap;

struct Near {
    name: String,
    /// The commits of the first-parent chain of R that the target does not have.
    count: usize,
    pick: Pick,
}

impl Finder<'_> {
    pub(super) fn target(&mut self, subject: &Subject) -> Result<Chosen> {
        let near = self.nearest_targets(subject)?;
        let Some(fewest) = near.iter().map(|near| near.count).min() else {
            return Ok(Chosen::Nothing);
        };
        let mut tied: Vec<Near> = near
            .into_iter()
            .filter(|near| near.count == fewest)
            .collect();
        let mut reason = Reason::Target;
        if tied.len() > 1
            && let Some(at) = self.default_among(subject.remote.as_deref(), &tied)
        {
            reason = Reason::Tie;
            tied = vec![tied.swap_remove(at)];
        }
        if let [
            Near {
                name,
                pick: Pick::One(target),
                ..
            },
        ] = &tied[..]
        {
            return Ok(Chosen::One {
                name: name.clone(),
                reason,
                tips: vec![target.tip],
            });
        }
        let mut candidates = Vec::new();
        for near in tied {
            let branches = match near.pick {
                Pick::One(branch) => vec![branch],
                Pick::Diverged(branches) => branches,
            };
            candidates.extend(self.candidates(subject.tip, &branches)?);
        }
        Ok(Chosen::Ambiguous(candidates))
    }

    /// Every target name that has a common history with R.
    fn nearest_targets(&mut self, subject: &Subject) -> Result<Vec<Near>> {
        let mut names = BTreeMap::<&str, Vec<RemoteBranch>>::new();
        for target in &self.branches.targets {
            names.entry(&target.name).or_default().push(target.clone());
        }
        let chain = self.first_parents(subject.tip)?;
        let mut near = Vec::new();
        for (name, branches) in names {
            let shared = self.sharing_history(subject.tip, branches)?;
            let Some(pick) = self.pick(&shared, subject.remote.as_deref())? else {
                continue;
            };
            let picked = match &pick {
                Pick::One(branch) => std::slice::from_ref(branch),
                Pick::Diverged(branches) => branches,
            };
            let mut count = chain.len();
            for branch in picked {
                count = count.min(self.beyond(&chain, branch.tip)?);
            }
            near.push(Near {
                name: name.to_string(),
                count,
                pick,
            });
        }
        Ok(near)
    }

    fn sharing_history(
        &mut self,
        tip: Oid,
        branches: Vec<RemoteBranch>,
    ) -> Result<Vec<RemoteBranch>> {
        let mut shared = Vec::new();
        for branch in branches {
            if self.fork(tip, &[branch.tip])?.is_some() {
                shared.push(branch);
            }
        }
        Ok(shared)
    }

    /// How many commits of `chain` the target at `tip` lacks. It has every commit below one that
    /// it has, so the first one is searched by halves.
    fn beyond(&self, chain: &[Oid], tip: Oid) -> Result<usize> {
        let (mut low, mut high) = (0, chain.len());
        while low < high {
            let middle = usize::midpoint(low, high);
            if self.contains(tip, chain[middle])? {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        Ok(low)
    }

    /// The tied target that is the default branch.
    fn default_among(&self, own: Option<&str>, tied: &[Near]) -> Option<usize> {
        let at = |name: &str| tied.iter().position(|near| near.name == name);
        for remote in preferred_remotes(own) {
            let default = self
                .defaults
                .iter()
                .find(|(other, name)| other == remote && at(name).is_some());
            if let Some((_, name)) = default {
                return at(name);
            }
        }
        // Without those remotes: only when every remote with a default among them agrees.
        let mut defaults: Vec<usize> = self
            .defaults
            .iter()
            .filter_map(|(_, name)| at(name))
            .collect();
        defaults.sort_unstable();
        defaults.dedup();
        match defaults[..] {
            [only] => Some(only),
            _ => None,
        }
    }
}
