//! What R is: a local branch, a remote branch or a commit.

use super::{Finder, Subject};
use crate::refs::HEADS;
use crate::unattended::printable;
use crate::{Error, Oid, Result};

impl Finder<'_> {
    /// R, as git reads `revision`.
    pub(super) fn subject(&self, revision: &str) -> Result<Subject> {
        let (tip, refname) = self.resolve(revision)?;
        let commit = Subject {
            tip,
            name: None,
            local: false,
            remote: None,
        };
        let Some(refname) = refname else {
            return Ok(commit);
        };
        if let Some(name) = refname.strip_prefix(HEADS) {
            return Ok(self.local_subject(name, tip));
        }
        Ok(self.tracking(&refname).map_or(commit, |branch| Subject {
            tip,
            name: Some(branch.name.clone()),
            local: false,
            remote: Some(branch.remote.clone()),
        }))
    }

    /// The commit that `revision` names, and the full name of its ref if it has one.
    fn resolve(&self, revision: &str) -> Result<(Oid, Option<String>)> {
        let unknown = |_| Error::UnknownRevision(printable(revision));
        let history = self.repo.history();
        let (object, reference) = history.revparse_ext(revision).map_err(unknown)?;
        let tip = object.peel_to_commit().map_err(unknown)?.id();
        // `HEAD` and `origin/HEAD` name another ref.
        let refname = reference.and_then(|reference| {
            let target = reference.symbolic_target().ok().flatten();
            let named = reference.name().ok();
            target.map(str::to_string).or(named.map(str::to_string))
        });
        Ok((tip, refname))
    }

    /// A finished parent, as the R of its own base.
    pub(super) fn subject_of(&self, name: &str) -> Result<Subject> {
        let group = self.group(name);
        if let Some(tip) = group.and_then(|group| group.local) {
            return Ok(self.local_subject(name, tip));
        }
        let branch = group
            .and_then(|group| group.remotes.first())
            .ok_or_else(|| Error::UnknownRevision(printable(name)))?;
        Ok(Subject {
            tip: branch.tip,
            name: Some(name.to_string()),
            local: false,
            remote: Some(branch.remote.clone()),
        })
    }

    fn local_subject(&self, name: &str, tip: Oid) -> Subject {
        let remote = self
            .local_branch(name)
            .and_then(|branch| self.branches.own_upstream(branch))
            .map(|upstream| upstream.remote.clone());
        Subject {
            tip,
            name: Some(name.to_string()),
            local: true,
            remote,
        }
    }
}
