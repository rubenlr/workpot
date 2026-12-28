//! Rule 2: bases that the config or the caller names. They are the whole list.

use super::direct::Direct;
use super::names::{Resolved, Speaks};
use super::{Doubt, Finder, Note, Reason, Setting, Subject, candidate};
use crate::Result;
use crate::refs::{HEADS, REMOTES};
use std::rc::Rc;

/// The explicit bases of R: the names as written, and who wrote them.
pub(super) struct Explicit {
    names: Vec<String>,
    by: Setting,
}

/// The key of the git config that names the bases of the local branch `name`.
pub(super) fn base_key(name: &str) -> String {
    format!("branch.{name}.base")
}

impl Finder<'_> {
    /// Every `branch.<name>.base`, else what the caller says.
    pub(super) fn explicit_bases(
        &mut self,
        subject: &Subject,
        caller: &[&str],
    ) -> Result<Option<Explicit>> {
        if let Some(name) = subject.local_name() {
            let key = base_key(name);
            let names: Vec<String> = self
                .configured()?
                .iter()
                .filter(|(found, _)| *found == key)
                .map(|(_, base)| base.clone())
                .collect();
            if !names.is_empty() {
                let by = Setting::Config;
                return Ok(Some(Explicit { names, by }));
            }
        }
        let names: Vec<String> = caller.iter().map(ToString::to_string).collect();
        let by = Setting::Caller;
        Ok((!names.is_empty()).then_some(Explicit { names, by }))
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
        explicit: &Explicit,
        direct: &mut Direct,
    ) -> Result<()> {
        let by = explicit.by;
        for (position, name) in explicit.names.iter().enumerate() {
            let found = match self.named(subject, name)? {
                Speaks::One(found) => found,
                Speaks::Diverged(candidates) => {
                    direct.doubt(Doubt::Ref(name.clone()), candidates);
                    continue;
                }
                // It no longer exists: say so.
                Speaks::Nothing => {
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
            let tips = self.base_tips(subject, &found, &reason)?;
            match self.fork(subject.tip, &tips)? {
                Some(fork) => {
                    let mut link = found.link(fork, reason, position);
                    link.tips = tips;
                    direct.links.push(link);
                }
                None => direct.notes.push(Note::NoCommonHistory {
                    name: Some(name.clone()),
                }),
            }
        }
        Ok(())
    }

    /// A full ref name stands for itself. A short one can be a local branch, a remote-tracking
    /// branch such as `origin/main`, or the name of a branch, for which rule 6 speaks.
    pub(super) fn named(&mut self, subject: &Subject, name: &str) -> Result<Speaks> {
        let local = |name: &str| {
            let branch = self.local_branch(name)?;
            Some(Resolved::local(&branch.name, branch.tip))
        };
        if name.starts_with("refs/") {
            let found = match name.strip_prefix(HEADS) {
                Some(branch) => local(branch),
                None => self.tracking(name).map(Resolved::remote),
            };
            return Ok(found.map_or(Speaks::Nothing, Speaks::One));
        }
        let Some(full) = self
            .tracking(&format!("{REMOTES}{name}"))
            .map(Resolved::remote)
        else {
            return self.speaks(subject.tip, name, subject.remote.as_deref());
        };
        // The same words can name a branch too.
        let other = local(name).or_else(|| {
            let remote = self.remote_branches.iter().find(|b| b.name == name);
            remote.map(Resolved::remote)
        });
        let Some(other) = other else {
            return Ok(Speaks::One(full));
        };
        let mut candidates = Vec::new();
        for found in [other, full] {
            let fork = self.fork(subject.tip, &[found.tip])?;
            candidates.push(candidate(&found.refname, fork));
        }
        Ok(Speaks::Diverged(candidates))
    }
}
