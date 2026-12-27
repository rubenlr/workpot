//! Rule 2: a base that the config or the caller names.

use super::targets::Pick;
use super::{
    Answer, Base, Finder, Reason, Setting, Subject, candidate, remote_refname, short_name,
};
use crate::branches::RemoteBranch;
use crate::refs::{HEADS, REMOTES};
use crate::{Oid, Result};

/// What a name stands for.
enum Named {
    Local(String, Oid),
    Remote(RemoteBranch),
    /// The name fits more than one ref, and nothing says which.
    Several(Vec<(String, Oid)>),
    Nothing,
}

impl Finder<'_> {
    /// `branch.<name>.base`, else what the caller says.
    pub(super) fn explicit_base(
        &self,
        subject: &Subject,
        caller: Option<&str>,
    ) -> Result<Option<(String, Setting)>> {
        if let Some(name) = subject.name.as_deref().filter(|_| subject.local) {
            let key = format!("branch.{name}.base");
            let configured = self
                .repo
                .config(r"^branch\..*\.base$")?
                .into_iter()
                // Git takes the last one.
                .rfind(|(found, _)| *found == key);
            if let Some((_, base)) = configured {
                return Ok(Some((base, Setting::Config)));
            }
        }
        Ok(caller.map(|base| (base.to_string(), Setting::Caller)))
    }

    pub(super) fn explicit(
        &mut self,
        subject: &Subject,
        name: &str,
        by: Setting,
        passed: &mut Vec<String>,
    ) -> Result<Answer> {
        let (branch, refname, tip) = match self.named(subject, name)? {
            Named::Local(name, tip) => (name.clone(), format!("{HEADS}{name}"), tip),
            Named::Remote(branch) => (branch.name.clone(), remote_refname(&branch), branch.tip),
            Named::Several(refs) => {
                let mut candidates = Vec::new();
                for (refname, tip) in refs {
                    let fork = self.fork(subject.tip, &[tip])?;
                    candidates.push(candidate(refname, fork));
                }
                return Ok(Answer::Ambiguous(candidates));
            }
            Named::Nothing => {
                return Ok(Answer::ExplicitGone {
                    name: name.to_string(),
                    by,
                });
            }
        };
        if subject.name.as_deref() == Some(&branch) {
            return Ok(Answer::ExplicitItself {
                name: name.to_string(),
                by,
            });
        }
        // Its own base led here.
        if passed.contains(&branch) {
            passed.push(branch);
            return Ok(Answer::Cycle(passed.clone()));
        }
        // Neither a target nor protected: a branch that can be a parent, and be finished.
        let target = self.branches.targets.iter().any(|t| t.name == branch);
        let open = !target && !self.branches.is_protected(&branch);
        let mut tips = vec![tip];
        if open {
            let counted = self.counted_tips(&branch)?;
            tips.extend(counted.current);
            // An earlier tip that holds all of R would leave R without work of its own, and
            // nothing but the name says that R was built on it.
            for earlier in counted.earlier {
                if !self.contains(earlier, subject.tip)? {
                    tips.push(earlier);
                }
            }
        }
        let Some(fork) = self.fork(subject.tip, &tips)? else {
            return Ok(Answer::NoCommonHistory);
        };
        if open {
            match self.finished(&branch) {
                Ok(true) => return self.past_finished(&branch, fork, passed),
                Ok(false) => {}
                Err(e) => {
                    self.not_judged(&branch, &e);
                    return Ok(Answer::Ambiguous(vec![candidate(refname, Some(fork))]));
                }
            }
        }
        Ok(Answer::Base(Base {
            name: short_name(&refname).to_string(),
            refname,
            tip,
            fork,
            reason: Reason::Explicit(by),
            finished: Vec::new(),
        }))
    }

    /// A full ref name stands for itself. A short one can be a local branch, a remote-tracking
    /// branch such as `origin/main`, or the name of a branch on remotes.
    fn named(&self, subject: &Subject, name: &str) -> Result<Named> {
        let local = |name: &str| {
            let branch = self.local_branch(name)?;
            Some((branch.name.clone(), branch.tip))
        };
        let tracking = |refname: &str| {
            self.remote_branches
                .iter()
                .find(|branch| remote_refname(branch) == refname)
                .cloned()
        };
        if name.starts_with("refs/") {
            let named = match name.strip_prefix(HEADS) {
                Some(branch) => local(branch).map(|(name, tip)| Named::Local(name, tip)),
                None => tracking(name).map(Named::Remote),
            };
            return Ok(named.unwrap_or(Named::Nothing));
        }
        let here = local(name);
        let full = tracking(&format!("{REMOTES}{name}"));
        let on_remotes: Vec<RemoteBranch> = self
            .remote_branches
            .iter()
            .filter(|branch| branch.name == name)
            .cloned()
            .collect();
        if let Some(full) = full {
            let other = here
                .map(|(name, tip)| (format!("{HEADS}{name}"), tip))
                .or_else(|| {
                    let other = on_remotes.first()?;
                    Some((remote_refname(other), other.tip))
                });
            return Ok(match other {
                Some(other) => Named::Several(vec![other, (remote_refname(&full), full.tip)]),
                None => Named::Remote(full),
            });
        }
        // A target is taken from the remote, so that an outdated local branch does no harm.
        let target = self.branches.targets.iter().any(|t| t.name == name);
        if !target && let Some((name, tip)) = here.clone() {
            return Ok(Named::Local(name, tip));
        }
        Ok(match self.pick(&on_remotes, subject.remote.as_deref())? {
            Some(Pick::One(branch)) => Named::Remote(branch),
            Some(Pick::Diverged(branches)) => Named::Several(
                branches
                    .iter()
                    .map(|branch| (remote_refname(branch), branch.tip))
                    .collect(),
            ),
            None => here.map_or(Named::Nothing, |(name, tip)| Named::Local(name, tip)),
        })
    }
}
