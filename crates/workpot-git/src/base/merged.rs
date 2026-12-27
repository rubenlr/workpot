//! Rule 4: which branch a merged commit came from. It is the one with the commit on its own
//! first-parent chain. The reflog of R and the message of the merge settle it when there are
//! several, then a target. A message is written by other people: a name in it only chooses among
//! real branches, or raises a doubt.

use super::{Finder, Subject};
use crate::{Oid, Result};

/// What a merged commit is.
pub(super) enum Identity {
    Branch(String),
    /// The own upstream, or another copy of R.
    Copy,
    /// The branch is gone, and its work landed: there is nothing to catch up with.
    Landed,
    /// The branch is gone, and its work has not landed.
    Gone(Option<String>),
    Ambiguous(Vec<String>),
}

impl Finder<'_> {
    /// `reflog` and `written` are what the reflog of R and the message call the merged branches.
    pub(super) fn identify(
        &mut self,
        subject: &Subject,
        commit: Oid,
        reflog: &[String],
        written: &[String],
    ) -> Result<Identity> {
        let own = subject.name.as_deref();
        let unjudged = self.unjudged.len();
        let having = self.having(commit, own)?;
        for claims in [reflog, written] {
            let named: Vec<&String> = having.iter().filter(|name| claims.contains(name)).collect();
            if let [name] = named[..] {
                return Ok(Identity::Branch(name.clone()));
            }
        }
        // A branch that could not be read might be the one: only a name can tell then.
        if self.unjudged.len() > unjudged {
            return Ok(Identity::Ambiguous(having));
        }
        let claimed: Vec<&String> = reflog.iter().chain(written).collect();
        if let Some(own) = own
            && (claimed.iter().any(|claim| *claim == own) || self.own_copy_has(own, commit)?)
        {
            return Ok(Identity::Copy);
        }
        let missing = claimed.iter().find(|claim| self.group(claim).is_none());
        if let Some(missing) = missing {
            let missing = (*missing).clone();
            return Ok(if self.has_landed(commit)? {
                Identity::Landed
            } else if having.is_empty() {
                Identity::Gone(Some(missing))
            } else {
                Identity::Ambiguous(having)
            });
        }
        // A real branch is named that does not have the commit: it may have been rewritten.
        let elsewhere: Vec<String> = claimed
            .iter()
            .filter(|claim| !having.contains(claim))
            .map(|claim| (*claim).clone())
            .collect();
        if !elsewhere.is_empty() && !self.has_landed(commit)? {
            let mut names = elsewhere;
            names.extend(having);
            names.dedup();
            return Ok(Identity::Ambiguous(names));
        }
        let targets: Vec<&String> = having.iter().filter(|name| self.is_target(name)).collect();
        Ok(match (&targets[..], &having[..]) {
            ([name], _) => Identity::Branch((*name).clone()),
            ([_, ..], _) => Identity::Ambiguous(targets.into_iter().cloned().collect()),
            ([], [name]) => Identity::Branch(name.clone()),
            ([], []) if self.has_landed(commit)? => Identity::Landed,
            ([], []) => Identity::Gone(None),
            ([], _) => Identity::Ambiguous(having),
        })
    }

    /// The branches other than R with `commit` on their first-parent chain.
    fn having(&mut self, commit: Oid, own: Option<&str>) -> Result<Vec<String>> {
        let names: Vec<String> = self
            .groups
            .keys()
            .filter(|name| Some(name.as_str()) != own)
            .cloned()
            .collect();
        let mut having = Vec::new();
        for name in names {
            match self.has_on_chain(&name, commit) {
                Ok(true) => having.push(name),
                Ok(false) => {}
                Err(e) => self.not_judged(&name, &e),
            }
        }
        Ok(having)
    }

    fn has_on_chain(&mut self, name: &str, commit: Oid) -> Result<bool> {
        let tips = self.counted_tips(name)?;
        // A fast-forward can move the chain the branch had to a side of its new one.
        let log = self.branch_reflog(name)?;
        let left = log.forwards.iter().map(|forward| forward.old);
        for tip in tips.current.into_iter().chain(tips.earlier).chain(left) {
            if self.chain(tip)?.contains(&commit) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a remote branch of R's name has `commit` on its first-parent chain.
    fn own_copy_has(&mut self, own: &str, commit: Oid) -> Result<bool> {
        let tips: Vec<Oid> = self
            .group(own)
            .map(|group| group.remotes.iter().map(|branch| branch.tip).collect())
            .unwrap_or_default();
        for tip in tips {
            if self.chain(tip)?.contains(&commit) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// In a target as it is, or by a rebase or a squash.
    fn has_landed(&mut self, commit: Oid) -> Result<bool> {
        Ok(self.unlanded(commit)?.is_empty() || self.proof(commit)?.is_some())
    }
}
