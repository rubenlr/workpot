//! The bases of one branch as rules 1 to 5 give them, before a finished one is replaced by its
//! own bases and before they are put in order.

use super::joined::Merge;
use super::link::Wanted;
use super::nearest::Chosen;
use super::source::Source;
use super::{Ambiguity, Doubt, Finder, Note, Reason, Subject, candidate};
use crate::branches::Skipped;
use crate::{Oid, Result};
use std::rc::Rc;

/// One base.
#[derive(Debug, Clone)]
pub(super) struct Link {
    /// The name of the branch, without a remote.
    pub(super) branch: String,
    pub(super) refname: String,
    pub(super) tip: Oid,
    pub(super) fork: Oid,
    pub(super) reason: Reason,
    pub(super) position: usize,
    /// It sorts with the joined bases, after the source. An explicit one does too.
    pub(super) joined: bool,
    pub(super) finished: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Direct {
    pub(super) links: Vec<Link>,
    pub(super) ambiguous: Vec<Ambiguity>,
    pub(super) notes: Vec<Note>,
    pub(super) unjudged: Vec<Skipped>,
}

impl Finder<'_> {
    /// The bases of R. `passed` are the finished branches that led here, R among them.
    pub(super) fn direct(
        &mut self,
        subject: &Subject,
        explicit: &[&str],
        passed: &[String],
    ) -> Result<Direct> {
        let outer = std::mem::take(&mut self.unjudged);
        let mut direct = Direct::default();
        let result = self.rules(subject, explicit, passed, &mut direct);
        direct.unjudged = std::mem::replace(&mut self.unjudged, outer);
        result.map(|()| direct)
    }

    /// As [`Self::direct`] for the branch `name`, once. A protected branch has none.
    pub(super) fn direct_of(
        &mut self,
        name: &str,
        own: Option<&str>,
        passed: &[String],
    ) -> Result<Rc<Direct>> {
        let key = (name.to_string(), passed.to_vec());
        if let Some(known) = self.direct.get(&key) {
            return Ok(Rc::clone(known));
        }
        let direct = match self.subject_named(name, own)? {
            Some(Ok(subject)) if !self.branches.is_protected(name) => {
                self.direct(&subject, &[], passed)?
            }
            Some(Err(candidates)) => Direct {
                ambiguous: vec![Ambiguity {
                    doubt: Doubt::Ref(name.to_string()),
                    candidates,
                }],
                ..Direct::default()
            },
            _ => Direct::default(),
        };
        let direct = Rc::new(direct);
        self.direct.insert(key, Rc::clone(&direct));
        Ok(direct)
    }

    fn rules(
        &mut self,
        subject: &Subject,
        explicit: &[&str],
        passed: &[String],
        direct: &mut Direct,
    ) -> Result<()> {
        // Rule 2: explicit bases are the whole list.
        if let Some((names, by)) = self.explicit_bases(subject, explicit)? {
            return self.explicit(subject, &names, by, direct);
        }
        // Rule 3: the source, from the reflog.
        let source = self.source(subject)?;
        // Rule 4: the merges of R.
        let merges = self.merges(subject, &source)?;
        match &source {
            Source::Branch { name, at } => self.created(subject, name, *at, passed, direct)?,
            // Rule 5: without a source from the reflog.
            Source::Unsaid | Source::Gone { .. } => {
                self.without_reflog(subject, passed, direct)?;
            }
        }
        if let Source::Gone { name, at } = &source {
            self.gone_source(subject, name, *at, direct)?;
        }
        self.join(subject, merges, direct)
    }

    /// Rule 3. A source that R was moved off, and that still has the commit R started at, is a
    /// doubt: R may have been rebased away from it.
    fn created(
        &mut self,
        subject: &Subject,
        name: &str,
        at: Oid,
        passed: &[String],
        direct: &mut Direct,
    ) -> Result<()> {
        if self.moved_off(subject, name, at)? {
            let mut candidates = Vec::new();
            self.candidate_for(subject, name, &mut candidates)?;
            let mut other = Direct::default();
            self.without_reflog(subject, passed, &mut other)?;
            candidates.extend(
                other
                    .links
                    .iter()
                    .filter(|link| link.branch != name)
                    .map(|link| candidate(&link.refname, Some(link.fork))),
            );
            candidates.extend(other.ambiguous.into_iter().flat_map(|a| a.candidates));
            direct.ambiguous.push(Ambiguity {
                doubt: Doubt::Source,
                candidates,
            });
            return Ok(());
        }
        let wanted = Wanted {
            name,
            reason: Reason::CreatedFrom,
            position: 0,
        };
        self.link(subject, &wanted, direct)
    }

    /// Rule 5: the nearest parent, else the target that R left last.
    fn without_reflog(
        &mut self,
        subject: &Subject,
        passed: &[String],
        direct: &mut Direct,
    ) -> Result<()> {
        let chosen = match self.parent(subject, passed)? {
            Chosen::Nothing => self.target(subject)?,
            chosen => chosen,
        };
        match chosen {
            Chosen::One { name, reason, tips } => {
                let speaks = self.speaks(subject.tip, &name, subject.remote.as_deref())?;
                match (speaks, self.fork(subject.tip, &tips)?) {
                    (super::names::Speaks::One(refname, tip), Some(fork)) => {
                        direct.links.push(Link {
                            branch: name,
                            refname,
                            tip,
                            fork,
                            reason,
                            position: 0,
                            joined: false,
                            finished: Vec::new(),
                        });
                    }
                    (super::names::Speaks::Diverged(candidates), _) => {
                        direct.ambiguous.push(Ambiguity {
                            doubt: Doubt::Ref(name),
                            candidates,
                        });
                    }
                    _ => direct
                        .notes
                        .push(Note::NoCommonHistory { name: Some(name) }),
                }
            }
            Chosen::Ambiguous(candidates) => direct.ambiguous.push(Ambiguity {
                doubt: Doubt::Source,
                candidates,
            }),
            Chosen::Nothing => direct.notes.push(Note::NoCommonHistory { name: None }),
        }
        Ok(())
    }

    /// Rule 4: the merged branches beside the source.
    fn join(&mut self, subject: &Subject, merges: Vec<Merge>, direct: &mut Direct) -> Result<()> {
        let source: Vec<String> = direct.links.iter().map(|l| l.branch.clone()).collect();
        for merge in self.not_of_the_source(merges, &source)? {
            self.add_merge(subject, merge, direct)?;
        }
        Ok(())
    }
}
