//! Rule 4: what was merged into R. Each merge commit on the first-parent chain of R that did not
//! come with the source or a target brought a branch in, and so did each fast-forward that the
//! reflog of R knows. A merge of another copy of R is not one; what was merged on that side is.

use super::direct::Direct;
use super::link::Wanted;
use super::merged::{Claims, Identity};
use super::message;
use super::reflogs::BranchReflog;
use super::source::Source;
use super::{Candidate, Doubt, Finder, Note, Reason, Subject};
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// A merge into R.
pub(super) struct Merge {
    /// The merge commit, or the commit that a fast-forward went to.
    commit: Oid,
    /// R made the commit itself, as its reflog says.
    made: bool,
    position: usize,
    identity: Identity,
}

/// The walk along the first-parent chain of R and of the copies of R that were merged into it.
struct Walk<'w> {
    subject: &'w Subject,
    log: Rc<BranchReflog>,
    /// Where the history of the source ends.
    created_at: Option<Oid>,
    targets: &'w HashSet<Oid>,
    /// Commits that came with a fast-forward to another branch.
    brought: HashSet<Oid>,
    seen: HashSet<Oid>,
    merges: Vec<Merge>,
}

impl Finder<'_> {
    pub(super) fn merges(&mut self, subject: &Subject, source: &Source) -> Result<Vec<Merge>> {
        let log = match subject.local_name() {
            Some(name) => self.branch_reflog(name)?,
            None => Rc::default(),
        };
        let mut targets = HashSet::new();
        let tips: Vec<Oid> = self.branches.targets.iter().map(|t| t.tip).collect();
        for tip in tips {
            targets.extend(self.chain(tip)?.iter().copied());
        }
        let created_at = match source {
            Source::Branch(start) | Source::Gone(start)
                if self.repo.history().find_commit(start.at).is_ok() =>
            {
                Some(start.at)
            }
            _ => None,
        };
        let mut walk = Walk {
            subject,
            log: Rc::clone(&log),
            created_at,
            targets: &targets,
            brought: HashSet::new(),
            seen: HashSet::new(),
            merges: Vec::new(),
        };
        let chain = self.first_parents(subject.tip)?;
        self.fast_forwards(&chain, &mut walk)?;
        let mut sides = self.walk(&chain, None, &mut walk)?;
        // A fast-forward to a branch that had merged R leaves R's own chain on a side.
        for forward in &log.forwards {
            if chain.contains(&forward.new) && !chain.contains(&forward.old) {
                let side = self.first_parents(forward.old)?;
                sides.extend(self.walk(&side, None, &mut walk)?);
            }
        }
        // The copies of R that were merged, and those merged into them. A list and no recursion:
        // a branch can have thousands of them, one inside the other.
        while let Some((side, position)) = sides.pop() {
            let chain = self.first_parents_until(side, &walk.seen)?;
            sides.extend(self.walk(&chain, Some(position), &mut walk)?);
        }
        Ok(walk.merges)
    }

    /// What the reflog says came in without a merge commit.
    fn fast_forwards(&mut self, chain: &[Oid], walk: &mut Walk<'_>) -> Result<()> {
        let subject = walk.subject;
        let log = Rc::clone(&walk.log);
        for forward in &log.forwards {
            let Some(at) = chain.iter().position(|commit| *commit == forward.new) else {
                continue;
            };
            let claims = Claims {
                reflog: self.reflog_claims(subject, &forward.message),
                ..Claims::default()
            };
            let identity = self.identify(subject, forward.new, &claims)?;
            if matches!(identity, Identity::Copy) {
                continue;
            }
            self.came_with(forward.old, &chain[at..], &mut walk.brought)?;
            walk.merges.push(Merge {
                commit: forward.new,
                made: true,
                position: chain.len() - at,
                identity,
            });
        }
        Ok(())
    }

    /// Adds to `brought` the commits of `chain` that `old` did not have yet.
    fn came_with(&self, old: Oid, chain: &[Oid], brought: &mut HashSet<Oid>) -> Result<()> {
        for commit in chain {
            if self.contains(old, *commit)? {
                break;
            }
            brought.insert(*commit);
        }
        Ok(())
    }

    /// Finds the merges of R along `chain`. `position` is that of the merge which led to a
    /// side; `None` on the chain of R itself. Returns the sides that are copies of R, each with
    /// the position of its merge.
    fn walk(
        &mut self,
        chain: &[Oid],
        position: Option<usize>,
        walk: &mut Walk<'_>,
    ) -> Result<Vec<(Oid, usize)>> {
        let mut copies = Vec::new();
        // R can have made merges on what a target has since taken over.
        let oldest_made = chain
            .iter()
            .rposition(|commit| walk.log.made_merges.contains(commit));
        for (at, id) in chain.iter().enumerate() {
            let made = walk.log.made_merges.contains(id);
            // What R started with, and what is on a target, is not from R.
            let started_with = match walk.created_at {
                Some(start) if !made => self.contains(start, *id)?,
                _ => false,
            };
            let landed = !made && walk.targets.contains(id);
            if started_with
                || (landed && oldest_made.is_none_or(|oldest| at > oldest))
                || !walk.seen.insert(*id)
            {
                break;
            }
            if !landed {
                let position = position.unwrap_or(chain.len() - at);
                self.merged_by(*id, position, walk, &mut copies)?;
            }
        }
        Ok(copies)
    }

    /// Adds what the commit `id` of R merged in, if it is a merge of its own.
    fn merged_by(
        &mut self,
        id: Oid,
        position: usize,
        walk: &mut Walk<'_>,
        copies: &mut Vec<(Oid, usize)>,
    ) -> Result<()> {
        let subject = walk.subject;
        let made = walk.log.made_merges.contains(&id);
        let commit = self.repo.history().find_commit(id)?;
        if commit.parent_count() < 2 || (!made && walk.brought.contains(&id)) {
            return Ok(());
        }
        let subject_line = String::from_utf8_lossy(commit.summary_bytes().unwrap_or_default());
        let entry = walk.log.merges.iter().find(|(new, _)| *new == id);
        let claims = Claims {
            reflog: entry
                .map(|(_, message)| self.reflog_claims(subject, message))
                .unwrap_or_default(),
            written: self.claims(&message::named_in_subject(&subject_line)),
        };
        let sides: Vec<Oid> = commit.parent_ids().skip(1).collect();
        for side in sides {
            let identity = self.identify(subject, side, &claims)?;
            if matches!(identity, Identity::Copy) {
                copies.push((side, position));
                continue;
            }
            walk.merges.push(Merge {
                commit: id,
                made,
                position,
                identity,
            });
        }
        Ok(())
    }

    /// Rule 4: the merged branches beside the source.
    pub(super) fn join(
        &mut self,
        subject: &Subject,
        merges: Vec<Merge>,
        direct: &mut Direct,
    ) -> Result<()> {
        let source: Vec<String> = direct.links.iter().map(|l| l.branch.clone()).collect();
        for merge in self.not_of_the_source(merges, &source)? {
            self.add_merge(subject, merge, direct)?;
        }
        Ok(())
    }

    /// A merge on the chain of the source came with it.
    fn not_of_the_source(&mut self, merges: Vec<Merge>, source: &[String]) -> Result<Vec<Merge>> {
        let mut theirs = HashSet::new();
        for name in source {
            // A target's own merges ended the walk already.
            if self.is_target(name) {
                continue;
            }
            let tips = self.counted_tips(name)?;
            for tip in tips.all() {
                theirs.extend(self.chain(tip)?.iter().copied());
            }
        }
        Ok(merges
            .into_iter()
            .filter(|merge| merge.made || !theirs.contains(&merge.commit))
            .collect())
    }

    /// Whether `name` is a part of the work of R that was made from it and is still open: R is
    /// its base, and not the other way round. A finished one is replaced by its own bases, as
    /// any base. When that cannot be told, it is no part.
    fn part_of(&mut self, subject: &Subject, name: &str) -> bool {
        let Some(own) = subject.name.as_deref() else {
            return false;
        };
        let open = self
            .made_from(name, own)
            .and_then(|made| Ok(made && !self.finished(name)?));
        open.unwrap_or_else(|e| {
            self.not_judged(name, &e);
            false
        })
    }

    fn add_merge(&mut self, subject: &Subject, merge: Merge, direct: &mut Direct) -> Result<()> {
        match merge.identity {
            Identity::Branch(name) => {
                let wanted = Wanted {
                    name: &name,
                    reason: Reason::Joined(merge.commit),
                    position: merge.position,
                };
                self.join_branch(subject, &wanted, direct)?;
            }
            Identity::Ambiguous(names) => {
                if let Some(candidates) = self.merged_candidates(subject, names)? {
                    direct.doubt(Doubt::Merge(merge.commit), candidates);
                }
            }
            Identity::Gone(name) => direct.notes.push(Note::MergedGone {
                name,
                commit: merge.commit,
            }),
            Identity::Copy | Identity::Landed => {}
        }
        Ok(())
    }

    /// The merged branch `wanted` is a base, once.
    fn join_branch(
        &mut self,
        subject: &Subject,
        wanted: &Wanted<'_>,
        direct: &mut Direct,
    ) -> Result<()> {
        if self.part_of(subject, wanted.name) {
            return Ok(());
        }
        let known = direct
            .links
            .iter_mut()
            .find(|link| link.branch == wanted.name);
        let Some(link) = known else {
            return self.link(subject, wanted, direct);
        };
        // Merged more than once: its place is that of the first merge.
        if matches!(link.reason, Reason::Joined(_)) && wanted.position < link.position {
            link.position = wanted.position;
            link.reason = wanted.reason.clone();
        }
        Ok(())
    }

    /// What one of `names` that was merged is in doubt between. Nothing when each of them is a
    /// part of the work of R: whichever it was, it is not a base.
    fn merged_candidates(
        &mut self,
        subject: &Subject,
        names: Vec<String>,
    ) -> Result<Option<Vec<Candidate>>> {
        if names.iter().all(|name| self.part_of(subject, name)) {
            return Ok(None);
        }
        let mut candidates = Vec::new();
        for name in names {
            self.candidate_for(subject, &name, &mut candidates)?;
        }
        Ok(Some(candidates))
    }
}
