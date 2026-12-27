//! Rule 2: a base that the config or the caller names.

use super::targets::Pick;
use super::{
    Answer, Base, Candidate, Finder, Reason, Setting, Subject, candidate, remote_refname,
    short_name,
};
use crate::branches::RemoteBranch;
use crate::refs::{HEADS, REMOTES};
use crate::{Oid, Result};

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

    /// Rule 2: sets only the name of the base; the fork commit still comes from the rules below,
    /// and a finished explicit base is treated as a finished parent.
    pub(super) fn explicit(
        &mut self,
        subject: &Subject,
        name: &str,
        by: Setting,
    ) -> Result<Answer> {
        let found = match self.named(subject, name)? {
            Named::One(found) => found,
            Named::Several(refs) => {
                return Ok(Answer::Ambiguous(self.ref_candidates(subject.tip, refs)?));
            }
            // It no longer exists: say so.
            Named::Nothing => {
                return Ok(Answer::ExplicitGone {
                    name: name.to_string(),
                    by,
                });
            }
        };
        if subject.name.as_deref() == Some(&found.branch) {
            return Ok(Answer::ExplicitItself {
                name: name.to_string(),
                by,
            });
        }
        // Its own base led here.
        if self.passed.contains(&found.branch) {
            self.passed.push(found.branch);
            return Ok(Answer::Cycle(self.passed.clone()));
        }
        self.explicit_answer(subject, found, by)
    }

    /// The fork commit of R with the explicit base, which hands on its own base when finished.
    fn explicit_answer(
        &mut self,
        subject: &Subject,
        found: Resolved,
        by: Setting,
    ) -> Result<Answer> {
        let own = subject.tip;
        let Resolved {
            branch,
            refname,
            tip,
        } = found;
        // A target is protected too: only another name can be a parent, and be finished.
        let open = !self.branches.is_protected(&branch);
        let tips = if open {
            self.explicit_tips(&branch, tip, own)?
        } else {
            vec![tip]
        };
        let Some(fork) = self.fork(own, &tips)? else {
            return Ok(Answer::NoCommonHistory);
        };
        if open {
            match self.finished(&branch) {
                Ok(true) => return self.past_finished(subject, &branch, fork),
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

    fn ref_candidates(&mut self, tip: Oid, refs: Vec<(String, Oid)>) -> Result<Vec<Candidate>> {
        let mut candidates = Vec::new();
        for (refname, other) in refs {
            let fork = self.fork(tip, &[other])?;
            candidates.push(candidate(refname, fork));
        }
        Ok(candidates)
    }

    /// The tips that give the fork commit with a base that can be a parent: `tip` and those that
    /// count for a rewritten parent.
    fn explicit_tips(&mut self, branch: &str, tip: Oid, own: Oid) -> Result<Vec<Oid>> {
        let counted = self.counted_tips(branch)?;
        let mut tips = vec![tip];
        tips.extend(counted.current);
        // An earlier tip that holds all of R would leave R without work of its own, and nothing
        // but the name says that R was built on it.
        for earlier in counted.earlier {
            if !self.contains(earlier, own)? {
                tips.push(earlier);
            }
        }
        Ok(tips)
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
        // A target is taken from the remote, so that an outdated local branch does no harm.
        let target = self.branches.targets.iter().any(|t| t.name == name);
        if !target && let Some(here) = here.clone() {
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
