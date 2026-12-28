//! What a push would publish of commits that were taken off the upstream of a branch below. The
//! merge of a local base brings them, or a rebase onto it: the guard of the branch itself does
//! not see them, as they never were on its own upstream.

use super::plan::{Planner, Push, own_upstream};
use super::removed;
use super::update::FromUpstream;
use crate::Result;
use crate::base::{Answer, Finder, Found};
use crate::branches::Branches;
use crate::refs::{HEADS, remotes, split_remote};
use std::collections::BTreeSet;

impl Planner<'_> {
    /// Why the branch `name` must not be pushed because of a local base, or of a base of one:
    /// commits that the push would add to its upstream carry what was taken off the upstream of
    /// that base, and is neither back there nor on a target. Only what a reflog shows counts.
    pub(super) fn taken_off_below(&self, branches: &Branches, name: &str) -> Result<Option<Push>> {
        let Some(upstream) = own_upstream(branches, name) else {
            return Ok(None);
        };
        let (Some(theirs), Some(found)) = (upstream.tip, &self.plan.found) else {
            return Ok(None);
        };
        let targets: Vec<_> = branches.targets.iter().map(|t| t.tip).collect();
        let pushed = self.to_be_added(theirs, &targets)?;
        if pushed.is_empty() {
            return Ok(None);
        }
        for base in self.local_bases(branches, name, found)? {
            let Some(theirs_of_base) = own_upstream(branches, &base) else {
                continue;
            };
            let Some(now) = theirs_of_base.tip else {
                continue;
            };
            // The same upstream is guarded as the branch's own.
            if theirs_of_base.tracking == upstream.tracking {
                continue;
            }
            let from = FromUpstream {
                repo: self.repo,
                branches,
                branch: &base,
                tip: now,
                upstream: theirs_of_base,
                before: &self.before,
            };
            let taken = from.all_taken_off(now)?;
            let mut published = targets.clone();
            published.push(now);
            let gone = removed::still_gone(self.repo, &taken, &published)?;
            if removed::brought_back(self.repo, &pushed, &gone, now, &targets)? {
                return Ok(Some(Push::TakenOffBelow {
                    remote: upstream.remote.clone(),
                    upstream: theirs_of_base.short_name(),
                    base,
                }));
            }
        }
        Ok(None)
    }

    /// The local branches that `name` is built on, the nearest first, as far as `found` and
    /// their own bases name them.
    fn local_bases(&self, branches: &Branches, name: &str, found: &Found) -> Result<Vec<String>> {
        let remotes = remotes(self.repo)?;
        // The local branch of a base, which can be named by its remote-tracking branch.
        let named = |found: &Found| -> Vec<String> {
            let Answer::Bases(graph) = &found.answer else {
                return Vec::new();
            };
            let of_bases = graph.bases.iter().flat_map(|base| {
                let own = base
                    .refname
                    .strip_prefix(HEADS)
                    .or_else(|| split_remote(&base.refname, &remotes).map(|(_, short)| short));
                own.into_iter()
                    .map(str::to_string)
                    .chain(base.finished.iter().cloned())
            });
            of_bases
                .filter(|base| branches.local.iter().any(|local| local.name == *base))
                .collect()
        };
        let mut finder = Finder::new(self.repo, branches)?;
        finder.remember(&self.before);
        let mut seen = BTreeSet::from([name.to_string()]);
        let mut bases = named(found);
        bases.retain(|base| seen.insert(base.clone()));
        let mut next = 0;
        while let Some(base) = bases.get(next).cloned() {
            next += 1;
            if branches.is_protected(&base) {
                continue;
            }
            match finder.find(&format!("{HEADS}{base}"), &[]) {
                Ok(found) => {
                    bases.extend(named(&found).into_iter().filter(|b| seen.insert(b.clone())));
                }
                Err(e) => log::warn!("cannot look for the bases of {base}: {e}"),
            }
        }
        Ok(bases)
    }
}
