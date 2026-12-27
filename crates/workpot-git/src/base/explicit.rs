//! Rule 2: bases that the config or the caller names. They are the whole list.

use super::direct::{Direct, Link};
use super::names::Pick;
use super::{
    Ambiguity, Candidate, Doubt, Finder, Note, Reason, Setting, Subject, candidate, remote_refname,
};
use crate::branches::RemoteBranch;
use crate::refs::{HEADS, REMOTES};
use crate::{Oid, Result};
use std::rc::Rc;

/// What a name stands for.
enum Named {
    One(Resolved),
    /// The name fits more than one ref, and nothing says which.
    Several(Vec<(String, Oid)>),
    Nothing,
}

/// The one ref that a name stands for.
struct Resolved {
    /// The name of the branch, without a remote.
    branch: String,
    refname: String,
    tip: Oid,
}

impl Named {
    fn local((branch, tip): (String, Oid)) -> Self {
        let refname = format!("{HEADS}{branch}");
        Self::One(Resolved {
            branch,
            refname,
            tip,
        })
    }

    fn remote(branch: &RemoteBranch) -> Self {
        Self::One(Resolved {
            branch: branch.name.clone(),
            refname: remote_refname(branch),
            tip: branch.tip,
        })
    }
}

impl Finder<'_> {
    /// Every `branch.<name>.base`, else what the caller says.
    pub(super) fn explicit_bases(
        &mut self,
        subject: &Subject,
        caller: &[&str],
    ) -> Result<Option<(Vec<String>, Setting)>> {
        if let Some(name) = subject.name.as_deref().filter(|_| subject.local) {
            let key = format!("branch.{name}.base");
            let configured: Vec<String> = self
                .configured()?
                .iter()
                .filter(|(found, _)| *found == key)
                .map(|(_, base)| base.clone())
                .collect();
            if !configured.is_empty() {
                return Ok(Some((configured, Setting::Config)));
            }
        }
        let caller: Vec<String> = caller.iter().map(ToString::to_string).collect();
        Ok((!caller.is_empty()).then_some((caller, Setting::Caller)))
    }

    fn configured(&mut self) -> Result<Rc<Vec<(String, String)>>> {
        if let Some(known) = &self.configured {
            return Ok(Rc::clone(known));
        }
        let read = Rc::new(self.repo.config(r"^branch\..*\.base$")?);
        self.configured = Some(Rc::clone(&read));
        Ok(read)
    }

    /// Sets only the names of the bases; the fork commits come from the history.
    pub(super) fn explicit(
        &mut self,
        subject: &Subject,
        names: &[String],
        by: Setting,
        direct: &mut Direct,
    ) -> Result<()> {
        for (position, name) in names.iter().enumerate() {
            let found = match self.named(subject, name)? {
                Named::One(found) => found,
                Named::Several(refs) => {
                    direct.ambiguous.push(Ambiguity {
                        doubt: Doubt::Ref(name.clone()),
                        candidates: self.ref_candidates(subject.tip, refs)?,
                    });
                    continue;
                }
                // It no longer exists: say so.
                Named::Nothing => {
                    direct.notes.push(Note::ExplicitGone {
                        name: name.clone(),
                        by,
                    });
                    continue;
                }
            };
            if subject.name.as_deref() == Some(&found.branch) {
                direct.notes.push(Note::ExplicitItself {
                    name: name.clone(),
                    by,
                });
                continue;
            }
            let reason = Reason::Explicit(by);
            let tips = if self.branches.is_protected(&found.branch) {
                vec![found.tip]
            } else {
                self.base_tips(subject, &found.branch, found.tip, &reason)?
            };
            match self.fork(subject.tip, &tips)? {
                Some(fork) => direct.links.push(Link {
                    branch: found.branch,
                    refname: found.refname,
                    tip: found.tip,
                    fork,
                    reason,
                    position,
                    joined: true,
                    finished: Vec::new(),
                }),
                None => direct.notes.push(Note::NoCommonHistory {
                    name: Some(name.clone()),
                }),
            }
        }
        Ok(())
    }

    fn ref_candidates(&mut self, tip: Oid, refs: Vec<(String, Oid)>) -> Result<Vec<Candidate>> {
        let mut candidates = Vec::new();
        for (refname, other) in refs {
            let fork = self.fork(tip, &[other])?;
            candidates.push(candidate(&refname, fork));
        }
        Ok(candidates)
    }

    /// A full ref name stands for itself. A short one can be a local branch, a remote-tracking
    /// branch such as `origin/main`, or the name of a branch on remotes.
    fn named(&self, subject: &Subject, name: &str) -> Result<Named> {
        let local = |name: &str| {
            let branch = self.local_branch(name)?;
            Some((branch.name.clone(), branch.tip))
        };
        if name.starts_with("refs/") {
            let named = match name.strip_prefix(HEADS) {
                Some(branch) => local(branch).map(Named::local),
                None => self.tracking(name).map(Named::remote),
            };
            return Ok(named.unwrap_or(Named::Nothing));
        }
        let here = local(name);
        let on_remotes: Vec<RemoteBranch> = self
            .remote_branches
            .iter()
            .filter(|branch| branch.name == name)
            .cloned()
            .collect();
        let Some(full) = self.tracking(&format!("{REMOTES}{name}")) else {
            return self.named_branch(subject, name, &on_remotes);
        };
        let other = here
            .map(|(name, tip)| (format!("{HEADS}{name}"), tip))
            .or_else(|| {
                let other = on_remotes.first()?;
                Some((remote_refname(other), other.tip))
            });
        Ok(match other {
            Some(other) => Named::Several(vec![other, (remote_refname(full), full.tip)]),
            None => Named::remote(full),
        })
    }

    /// The name of a branch: a target means the branch on a remote, any other name the local
    /// branch first.
    fn named_branch(
        &self,
        subject: &Subject,
        name: &str,
        on_remotes: &[RemoteBranch],
    ) -> Result<Named> {
        let here = self
            .local_branch(name)
            .map(|branch| (branch.name.clone(), branch.tip));
        if !self.is_target(name)
            && let Some(here) = here.clone()
        {
            return Ok(Named::local(here));
        }
        Ok(match self.pick(on_remotes, subject.remote.as_deref())? {
            Some(Pick::One(branch)) => Named::remote(&branch),
            Some(Pick::Diverged(branches)) => Named::Several(
                branches
                    .iter()
                    .map(|branch| (remote_refname(branch), branch.tip))
                    .collect(),
            ),
            None => here.map_or(Named::Nothing, Named::local),
        })
    }
}
