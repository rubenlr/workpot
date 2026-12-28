//! Rule 6: one branch on several remotes counts once: the one that contains the others. If they
//! have diverged: `upstream`, then the remote of the own upstream, then `origin`. In a fork this
//! keeps `upstream/main` as the base after the first push to `origin`. A target is taken from the
//! remote, so that an outdated local branch does no harm; any other name the local branch first.

use super::{Candidate, Finder, candidate, remote_refname};
use crate::branches::RemoteBranch;
use crate::refs::HEADS;
use crate::{Oid, Result};

/// The refs of one branch name on the remotes, as far as they are one branch.
pub(super) enum Pick {
    One(RemoteBranch),
    /// They have diverged, and none of the preferred remotes has it.
    Diverged(Vec<RemoteBranch>),
}

/// The one ref that stands for a branch name.
pub(super) struct Resolved {
    /// The name of the branch, without a remote.
    pub(super) branch: String,
    pub(super) refname: String,
    pub(super) tip: Oid,
}

impl Resolved {
    pub(super) fn local(name: &str, tip: Oid) -> Self {
        Self {
            branch: name.to_string(),
            refname: format!("{HEADS}{name}"),
            tip,
        }
    }

    pub(super) fn remote(branch: &RemoteBranch) -> Self {
        Self {
            branch: branch.name.clone(),
            refname: remote_refname(branch),
            tip: branch.tip,
        }
    }
}

/// The ref that speaks for a branch name.
pub(super) enum Speaks {
    One(Resolved),
    Diverged(Vec<Candidate>),
    Nothing,
}

impl Finder<'_> {
    /// The one that contains the others, else that of `upstream`, `own` or `origin`.
    pub(super) fn pick(
        &self,
        branches: &[RemoteBranch],
        own: Option<&str>,
    ) -> Result<Option<Pick>> {
        let tips: Vec<Oid> = branches.iter().map(|branch| branch.tip).collect();
        let uncovered = self.uncovered(&tips)?;
        let heads: Vec<&RemoteBranch> = branches
            .iter()
            .filter(|branch| uncovered.contains(&branch.tip))
            .collect();
        let chosen = preferred_remotes(own)
            .find_map(|remote| heads.iter().find(|head| head.remote == remote));
        if let Some(chosen) = chosen {
            return Ok(Some(Pick::One((*chosen).clone())));
        }
        let Some(first) = heads.first() else {
            return Ok(None);
        };
        Ok(Some(if heads.iter().all(|head| head.tip == first.tip) {
            Pick::One((*first).clone())
        } else {
            Pick::Diverged(heads.into_iter().cloned().collect())
        }))
    }

    /// The ref of the branch `name`, for R at `tip` whose own upstream is on `own`.
    pub(super) fn speaks(&mut self, tip: Oid, name: &str, own: Option<&str>) -> Result<Speaks> {
        let group = self.group(name).cloned().unwrap_or_default();
        if let Some(local) = group.local
            && !self.is_target(name)
        {
            return Ok(Speaks::One(Resolved::local(name, local)));
        }
        Ok(match self.pick(&group.remotes, own)? {
            Some(Pick::One(branch)) => Speaks::One(Resolved::remote(&branch)),
            Some(Pick::Diverged(branches)) => Speaks::Diverged(self.candidates(tip, &branches)?),
            None => group.local.map_or(Speaks::Nothing, |local| {
                Speaks::One(Resolved::local(name, local))
            }),
        })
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
                Ok(candidate(&remote_refname(branch), fork))
            })
            .collect()
    }

    /// The name of the default branch: that of `upstream`, `own` or `origin`, else the one that
    /// every remote agrees on.
    pub(super) fn default_name(&self, own: Option<&str>) -> Option<&str> {
        let of = |remote: &str| {
            self.defaults
                .iter()
                .find(|(other, _)| other == remote)
                .map(|(_, name)| name.as_str())
        };
        preferred_remotes(own).find_map(of).or_else(|| {
            let (_, first) = self.defaults.first()?;
            let agreed = self.defaults.iter().all(|(_, name)| name == first);
            agreed.then_some(first.as_str())
        })
    }
}

/// The order for a branch that several remotes have.
pub(super) fn preferred_remotes(own: Option<&str>) -> impl Iterator<Item = &str> {
    [Some("upstream"), own, Some("origin")]
        .into_iter()
        .flatten()
}
