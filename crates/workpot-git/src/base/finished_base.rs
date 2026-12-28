//! Finished base: it is replaced by its own bases, and the fork commit stays the last commit that
//! R shares with it. `catchup` needs both, or it replays the commits of the parent again.

use super::direct::Direct;
use super::link::Link;
use super::{Doubt, Finder, Note, Reason, Subject, candidate};
use crate::Result;

impl Finder<'_> {
    /// `direct` without finished bases. `path` is R and the finished branches on the way here.
    pub(super) fn without_finished(
        &mut self,
        subject: &Subject,
        direct: &Direct,
        path: &mut Vec<String>,
    ) -> Result<Direct> {
        self.unjudged.extend(direct.unjudged.iter().cloned());
        let mut out = Direct {
            links: Vec::new(),
            ..direct.clone()
        };
        for link in &direct.links {
            if path.contains(&link.branch) {
                out.notes.extend(cycle(path, link));
                continue;
            }
            // A protected branch is never finished.
            if self.branches.is_protected(&link.branch) {
                self.add(&mut out, link.clone())?;
                continue;
            }
            match self.finished(&link.branch) {
                Ok(false) => self.add(&mut out, link.clone())?,
                Ok(true) => {
                    let theirs = self.bases_of_finished(subject, link, path)?;
                    self.take_over(&mut out, theirs)?;
                }
                Err(e) => {
                    self.not_judged(&link.branch, &e);
                    let candidates = vec![candidate(&link.refname, Some(link.fork))];
                    out.doubt(Doubt::Finished(link.branch.clone()), candidates);
                }
            }
        }
        Ok(out)
    }

    /// What takes the place of the finished branch `link`: its own bases, with its fork commit.
    fn bases_of_finished(
        &mut self,
        subject: &Subject,
        link: &Link,
        path: &mut Vec<String>,
    ) -> Result<Direct> {
        path.push(link.branch.clone());
        let theirs = self.direct_of(&link.branch, subject.remote.as_deref(), path)?;
        let mut theirs = self.without_finished(subject, &theirs, path)?;
        path.pop();
        for base in &mut theirs.links {
            base.fork = link.fork;
            base.position = link.position;
            base.joined = link.joined;
            base.finished.insert(0, link.branch.clone());
            base.tips.extend(link.tips.iter().copied());
            base.former_tips
                .extend(link.tips.iter().chain(&link.former_tips).copied());
        }
        let candidates = theirs.ambiguous.iter_mut().flat_map(|a| &mut a.candidates);
        for candidate in candidates {
            candidate.fork = Some(link.fork);
        }
        Ok(theirs)
    }

    /// Puts what takes the place of a finished base into `out`.
    fn take_over(&mut self, out: &mut Direct, theirs: Direct) -> Result<()> {
        for base in theirs.links {
            self.add(out, base)?;
        }
        out.ambiguous.extend(theirs.ambiguous);
        out.notes.extend(theirs.notes);
        Ok(())
    }

    /// A base that R has already is once in the list. The later fork commit stays: what is before
    /// it belongs to a base.
    fn add(&mut self, out: &mut Direct, link: Link) -> Result<()> {
        let Some(known) = out.links.iter_mut().find(|k| k.branch == link.branch) else {
            out.links.push(link);
            return Ok(());
        };
        known.tips.extend(link.tips);
        known.former_tips.extend(link.former_tips);
        if self.contains(link.fork, known.fork)? {
            known.fork = link.fork;
        }
        for finished in link.finished {
            if !known.finished.contains(&finished) {
                known.finished.push(finished);
            }
        }
        Ok(())
    }
}

/// Explicit bases that lead back to a finished branch of `path` are a cycle, which is said. Any
/// other base ends there without a word.
fn cycle(path: &[String], link: &Link) -> Option<Note> {
    matches!(link.reason, Reason::Explicit(_)).then(|| {
        let cycle = path.iter().chain([&link.branch]).cloned().collect();
        Note::Cycle(cycle)
    })
}
