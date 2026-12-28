//! What R is: a local branch, a remote branch or a commit.

use super::names::Speaks;
use super::{Candidate, Finder};
use crate::refs::HEADS;
use crate::unattended::printable;
use crate::{Error, Oid, Result};

/// What a base is looked for.
#[derive(Debug, Clone)]
pub(super) struct Subject {
    pub(super) tip: Oid,
    /// The name of the branch, without a remote. `None` for a commit.
    pub(super) name: Option<String>,
    /// A local branch: it has a config and a reflog of its own.
    local: bool,
    /// The remote of the own upstream, or of the remote branch.
    pub(super) remote: Option<String>,
}

impl Subject {
    /// The name of R, when it is a local branch.
    pub(super) fn local_name(&self) -> Option<&str> {
        self.name.as_deref().filter(|_| self.local)
    }
}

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

    /// The branch `name` as the R of its own bases: the local branch, which has the reflog and
    /// the config, else the ref that speaks for it. `Err` holds the candidates when the remotes
    /// do not agree.
    pub(super) fn subject_named(
        &mut self,
        name: &str,
        own: Option<&str>,
    ) -> Result<Option<std::result::Result<Subject, Vec<Candidate>>>> {
        if let Some(branch) = self.local_branch(name) {
            return Ok(Some(Ok(self.local_subject(name, branch.tip))));
        }
        let Some(group) = self.group(name) else {
            return Ok(None);
        };
        let Some(any) = group.remotes.first().map(|branch| branch.tip) else {
            return Ok(None);
        };
        Ok(match self.speaks(any, name, own)? {
            Speaks::One(found) => Some(Ok(Subject {
                tip: found.tip,
                name: Some(name.to_string()),
                local: false,
                remote: self
                    .tracking(&found.refname)
                    .map(|branch| branch.remote.clone()),
            })),
            Speaks::Diverged(candidates) => Some(Err(candidates)),
            Speaks::Nothing => None,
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
