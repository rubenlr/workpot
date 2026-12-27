//! Rule 3: the target, and which remote speaks for a branch that several of them have.

use super::{
    Answer, Base, Candidate, Finder, Reason, Subject, TieBreak, candidate, remote_refname,
};
use crate::branches::RemoteBranch;
use crate::{Oid, Result};
use std::collections::BTreeMap;

/// The refs of one branch name on the remotes, as far as they are one branch.
pub(super) enum Pick {
    One(RemoteBranch),
    /// They have diverged, and none of the preferred remotes has it.
    Diverged(Vec<RemoteBranch>),
}

struct Near {
    name: String,
    /// The commits of R that are not in the target.
    count: usize,
    pick: Pick,
}

impl Finder<'_> {
    /// The one that contains the others, else that of `upstream`, `own` or `origin`.
    pub(super) fn pick(
        &self,
        branches: &[RemoteBranch],
        own: Option<&str>,
    ) -> Result<Option<Pick>> {
        let mut heads: Vec<RemoteBranch> = Vec::new();
        for branch in branches {
            let mut covered = false;
            for other in branches {
                covered |= other.tip != branch.tip && self.contains(other.tip, branch.tip)?;
            }
            if !covered {
                heads.push(branch.clone());
            }
        }
        let chosen = preferred_remotes(own)
            .find_map(|remote| heads.iter().find(|head| head.remote == remote));
        if let Some(chosen) = chosen {
            return Ok(Some(Pick::One(chosen.clone())));
        }
        let Some(first) = heads.first() else {
            return Ok(None);
        };
        Ok(Some(if heads.iter().all(|head| head.tip == first.tip) {
            Pick::One(first.clone())
        } else {
            Pick::Diverged(heads)
        }))
    }

    /// Rules 3 and 7: the target with the fewest commits in `T..R`, which tells `main` from a
    /// `release/*` branch.
    pub(super) fn target(&mut self, subject: &Subject) -> Result<Answer> {
        let near = self.nearest_targets(subject)?;
        let Some(fewest) = near.iter().map(|near| near.count).min() else {
            return Ok(Answer::NoCommonHistory);
        };
        let mut tied: Vec<Near> = near
            .into_iter()
            .filter(|near| near.count == fewest)
            .collect();
        let mut reason = Reason::Target;
        if tied.len() > 1
            && let Some((at, by)) = self.settle(subject, &tied)?
        {
            reason = Reason::Tie(by);
            tied = vec![tied.swap_remove(at)];
        }
        if let [
            Near {
                pick: Pick::One(target),
                ..
            },
        ] = &tied[..]
        {
            let target = target.clone();
            return self.found(subject, &target, reason);
        }
        self.tied_candidates(subject.tip, tied)
            .map(Answer::Ambiguous)
    }

    fn tied_candidates(&mut self, tip: Oid, tied: Vec<Near>) -> Result<Vec<Candidate>> {
        let mut candidates = Vec::new();
        for near in tied {
            let branches = match near.pick {
                Pick::One(branch) => vec![branch],
                Pick::Diverged(branches) => branches,
            };
            candidates.extend(self.candidates(tip, &branches)?);
        }
        Ok(candidates)
    }

    /// Every target name that has a common history with R.
    fn nearest_targets(&mut self, subject: &Subject) -> Result<Vec<Near>> {
        let mut names = BTreeMap::<&str, Vec<RemoteBranch>>::new();
        for target in &self.branches.targets {
            names.entry(&target.name).or_default().push(target.clone());
        }
        let mut near = Vec::new();
        for (name, branches) in names {
            let shared = self.sharing_history(subject.tip, branches)?;
            let Some(pick) = self.pick(&shared, subject.remote.as_deref())? else {
                continue;
            };
            near.push(Near {
                name: name.to_string(),
                count: self.commits_beyond(subject.tip, &pick)?,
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

    /// `git rev-list --count T..R`, the fewest over the refs of the target.
    fn commits_beyond(&self, tip: Oid, target: &Pick) -> Result<usize> {
        let of = match target {
            Pick::One(branch) => std::slice::from_ref(branch),
            Pick::Diverged(branches) => branches,
        };
        let mut count = usize::MAX;
        for branch in of {
            let history = self.repo.history();
            count = count.min(history.graph_ahead_behind(tip, branch.tip)?.0);
        }
        Ok(count)
    }

    /// On a tie, take the one that R was created from, then the default branch.
    fn settle(&mut self, subject: &Subject, tied: &[Near]) -> Result<Option<(usize, TieBreak)>> {
        let at = |name: &str| tied.iter().position(|near| near.name == name);
        if let Some(from) = self.created_from(subject)?
            && let Some(at) = at(&from)
        {
            return Ok(Some((at, TieBreak::CreatedFrom)));
        }
        Ok(self
            .default_branch(subject.remote.as_deref(), tied)
            .map(|at| (at, TieBreak::DefaultBranch)))
    }

    /// The tied target that is the default branch.
    fn default_branch(&self, own: Option<&str>, tied: &[Near]) -> Option<usize> {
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
            [at] => Some(at),
            _ => None,
        }
    }

    fn found(
        &mut self,
        subject: &Subject,
        target: &RemoteBranch,
        reason: Reason,
    ) -> Result<Answer> {
        let Some(fork) = self.fork(subject.tip, &[target.tip])? else {
            return Ok(Answer::NoCommonHistory);
        };
        let refname = remote_refname(target);
        Ok(Answer::Base(Base {
            name: super::short_name(&refname).to_string(),
            refname,
            tip: target.tip,
            fork,
            reason,
            finished: Vec::new(),
        }))
    }

    pub(super) fn candidates(
        &mut self,
        tip: Oid,
        branches: &[RemoteBranch],
    ) -> Result<Vec<Candidate>> {
        branches
            .iter()
            .map(|branch| {
                let fork = self.fork(tip, &[branch.tip])?;
                Ok(candidate(remote_refname(branch), fork))
            })
            .collect()
    }
}

/// The order for a branch that several remotes have. In a fork, this keeps `upstream` ahead of
/// `origin`, also after the first push there.
fn preferred_remotes(own: Option<&str>) -> impl Iterator<Item = &str> {
    [Some("upstream"), own, Some("origin")]
        .into_iter()
        .flatten()
}
