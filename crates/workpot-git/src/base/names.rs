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

/// The ref that speaks for a branch name.
pub(super) enum Speaks {
    One(String, Oid),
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

    /// The ref of the branch `name`, for R whose own upstream is on `own`.
    pub(super) fn speaks(&mut self, r: Oid, name: &str, own: Option<&str>) -> Result<Speaks> {
        let group = self.group(name).cloned().unwrap_or_default();
        if let Some(tip) = group.local
            && !(self.is_target(name))
        {
            return Ok(Speaks::One(format!("{HEADS}{name}"), tip));
        }
        Ok(match self.pick(&group.remotes, own)? {
            Some(Pick::One(branch)) => Speaks::One(remote_refname(&branch), branch.tip),
            Some(Pick::Diverged(branches)) => Speaks::Diverged(self.candidates(r, &branches)?),
            None => group.local.map_or(Speaks::Nothing, |tip| {
                Speaks::One(format!("{HEADS}{name}"), tip)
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
