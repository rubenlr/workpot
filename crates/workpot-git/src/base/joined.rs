//! Rule 4: what was merged into R. Each merge commit on the first-parent chain of R that did not
//! come with the source or a target brought a branch in, and so did each fast-forward that the
//! reflog of R knows. A merge of another copy of R is not one; what was merged on that side is.

use super::direct::Direct;
use super::link::Wanted;
use super::merged::Identity;
use super::message;
use super::reflogs::BranchReflog;
use super::source::Source;
use super::{Ambiguity, Doubt, Finder, Note, Reason, Subject};
use crate::{Oid, Result};
use std::collections::HashSet;
use std::rc::Rc;

/// A merge into R.
pub(super) struct Merge {
    /// The merge commit, or the commit that a fast-forward went to.
    pub(super) commit: Oid,
    /// R made the commit itself, as its reflog says.
    made: bool,
    position: usize,
    identity: Identity,
}

/// The walk along the first-parent chain of R and of the copies of R that were merged into it.
struct Walk<'w> {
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
        let log = match subject.name.as_deref().filter(|_| subject.local) {
            Some(name) => self.branch_reflog(name)?,
            None => Rc::default(),
        };
        let mut targets = HashSet::new();
        let tips: Vec<Oid> = self.branches.targets.iter().map(|t| t.tip).collect();
        for tip in tips {
            targets.extend(self.chain(tip)?.iter().copied());
        }
        let created_at = match source {
            Source::Branch { at, .. } | Source::Gone { at, .. }
                if self.repo.history().find_commit(*at).is_ok() =>
            {
                Some(*at)
            }
            _ => None,
        };
        let mut walk = Walk {
            log: Rc::clone(&log),
            created_at,
            targets: &targets,
            brought: HashSet::new(),
            seen: HashSet::new(),
            merges: Vec::new(),
        };
        let chain = self.first_parents(subject.tip)?;
        self.fast_forwards(subject, &chain, &mut walk)?;
        self.walk(subject, &chain, None, &mut walk)?;
        // A fast-forward to a branch that had merged R leaves R's own chain on a side.
        for forward in &log.forwards {
            if chain.contains(&forward.new) && !chain.contains(&forward.old) {
                let side = self.first_parents(forward.old)?;
                self.walk(subject, &side, None, &mut walk)?;
            }
        }
        Ok(walk.merges)
    }

    /// What the reflog says came in without a merge commit.
    fn fast_forwards(
        &mut self,
        subject: &Subject,
        chain: &[Oid],
        walk: &mut Walk<'_>,
    ) -> Result<()> {
        let log = Rc::clone(&walk.log);
        for forward in &log.forwards {
            let Some(at) = chain.iter().position(|commit| *commit == forward.new) else {
                continue;
            };
            let claims = self.reflog_claims(subject, &forward.message);
            let identity = self.identify(subject, forward.new, &claims, &[])?;
            if matches!(identity, Identity::Copy) {
                continue;
            }
            for commit in &chain[at..] {
                if self.contains(forward.old, *commit)? {
                    break;
                }
                walk.brought.insert(*commit);
            }
            walk.merges.push(Merge {
                commit: forward.new,
                made: true,
                position: chain.len() - at,
                identity,
            });
        }
        Ok(())
    }

    /// `position` is that of the merge which led to a side; `None` on the chain of R itself.
    fn walk(
        &mut self,
        subject: &Subject,
        chain: &[Oid],
        position: Option<usize>,
        walk: &mut Walk<'_>,
    ) -> Result<()> {
        // R can have made merges on what a target has since taken over.
        let own = chain
            .iter()
            .rposition(|commit| walk.log.made_merges.contains(commit));
        for (at, id) in chain.iter().enumerate() {
            let made = walk.log.made_merges.contains(id);
            // What R started with, and what is on a target, is not from R.
            let start = match walk.created_at {
                Some(start) if !made => self.contains(start, *id)?,
                _ => false,
            };
            let landed = !made && walk.targets.contains(id);
            if start || (landed && own.is_none_or(|own| at > own)) || !walk.seen.insert(*id) {
                break;
            }
            if landed {
                continue;
            }
            let commit = self.repo.history().find_commit(*id)?;
            if commit.parent_count() < 2 || (!made && walk.brought.contains(id)) {
                continue;
            }
            let subject_line = String::from_utf8_lossy(commit.summary_bytes().unwrap_or_default());
            let claims = walk
                .log
                .merges
                .iter()
                .find(|(new, _)| new == id)
                .map(|(_, message)| self.reflog_claims(subject, message))
                .unwrap_or_default();
            let written = self.claims(&message::named_in_subject(&subject_line));
            let position = position.unwrap_or(chain.len() - at);
            let sides: Vec<Oid> = commit.parent_ids().skip(1).collect();
            for side in sides {
                let identity = self.identify(subject, side, &claims, &written)?;
                if matches!(identity, Identity::Copy) {
                    let side = self.first_parents(side)?;
                    self.walk(subject, &side, Some(position), walk)?;
                    continue;
                }
                walk.merges.push(Merge {
                    commit: *id,
                    made,
                    position,
                    identity,
                });
            }
        }
        Ok(())
    }

    /// A merge on the chain of the source came with it.
    pub(super) fn not_of_the_source(
        &mut self,
        merges: Vec<Merge>,
        source: &[String],
    ) -> Result<Vec<Merge>> {
        let mut theirs = HashSet::new();
        for name in source {
            // A target's own merges ended the walk already.
            if self.is_target(name) {
                continue;
            }
            let tips = self.counted_tips(name)?;
            for tip in tips.current.into_iter().chain(tips.earlier) {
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

    pub(super) fn add_merge(
        &mut self,
        subject: &Subject,
        merge: Merge,
        direct: &mut Direct,
    ) -> Result<()> {
        match merge.identity {
            Identity::Branch(name) => {
                if self.part_of(subject, &name) {
                    return Ok(());
                }
                let at = direct.links.iter_mut().find(|link| link.branch == name);
                if let Some(link) = at {
                    // Merged more than once: its place is that of the first merge.
                    if matches!(link.reason, Reason::Joined(_)) && merge.position < link.position {
                        link.position = merge.position;
                        link.reason = Reason::Joined(merge.commit);
                    }
                    return Ok(());
                }
                let wanted = Wanted {
                    name: &name,
                    reason: Reason::Joined(merge.commit),
                    position: merge.position,
                };
                self.link(subject, &wanted, direct)?;
            }
            Identity::Ambiguous(names) => {
                // Whichever it was, it is not a base.
                if names.iter().all(|name| self.part_of(subject, name)) {
                    return Ok(());
                }
                let mut candidates = Vec::new();
                for name in names {
                    self.candidate_for(subject, &name, &mut candidates)?;
                }
                direct.ambiguous.push(Ambiguity {
                    doubt: Doubt::Merge(merge.commit),
                    candidates,
                });
            }
            Identity::Gone(name) => direct.notes.push(Note::MergedGone {
                name,
                commit: merge.commit,
            }),
            Identity::Copy | Identity::Landed => {}
        }
        Ok(())
    }
}
