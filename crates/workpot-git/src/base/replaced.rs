//! Finished base: it is replaced by its own bases, and the fork commit stays the last commit that
//! R shares with it. `catchup` needs both, or it replays the commits of the parent again.

use super::direct::{Direct, Link};
use super::{Ambiguity, Doubt, Finder, Note, Reason, Subject, candidate};
use crate::Result;

impl Finder<'_> {
    /// `direct` without finished bases. `path` is R and the finished branches on the way here.
    pub(super) fn replaced(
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
                if matches!(link.reason, Reason::Explicit(_)) {
                    let mut cycle = path.clone();
                    cycle.push(link.branch.clone());
                    out.notes.push(Note::Cycle(cycle));
                }
                continue;
            }
            // A protected branch is never finished.
            if self.branches.is_protected(&link.branch) {
                self.add(&mut out, link.clone())?;
                continue;
            }
            match self.finished(&link.branch) {
                Ok(false) => self.add(&mut out, link.clone())?,
                Ok(true) => self.pass(subject, link, path, &mut out)?,
                Err(e) => {
                    self.not_judged(&link.branch, &e);
                    out.ambiguous.push(Ambiguity {
                        doubt: Doubt::Finished(link.branch.clone()),
                        candidates: vec![candidate(&link.refname, Some(link.fork))],
                    });
                }
            }
        }
        Ok(out)
    }

    /// Put the bases of the finished branch `link` in its place.
    fn pass(
        &mut self,
        subject: &Subject,
        link: &Link,
        path: &mut Vec<String>,
        out: &mut Direct,
    ) -> Result<()> {
        path.push(link.branch.clone());
        let theirs = self.direct_of(&link.branch, subject.remote.as_deref(), path)?;
        let theirs = self.replaced(subject, &theirs, path)?;
        path.pop();
        for mut base in theirs.links {
            base.fork = link.fork;
            base.position = link.position;
            base.joined = link.joined;
            base.finished.insert(0, link.branch.clone());
            self.add(out, base)?;
        }
        for mut ambiguity in theirs.ambiguous {
            for candidate in &mut ambiguity.candidates {
                candidate.fork = Some(link.fork);
            }
            out.ambiguous.push(ambiguity);
        }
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
