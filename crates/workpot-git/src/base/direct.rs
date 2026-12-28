//! The bases of one branch as rules 1 to 5 give them, before a finished one is replaced by its
//! own bases and before they are put in order.

use super::link::{Link, Wanted};
use super::names::Speaks;
use super::nearest::Chosen;
use super::source::Source;
use super::{Ambiguity, Candidate, Doubt, Finder, Note, Reason, Subject, candidate};
use crate::Result;
use crate::branches::Skipped;
use std::rc::Rc;

#[derive(Debug, Clone, Default)]
pub(super) struct Direct {
    pub(super) links: Vec<Link>,
    pub(super) ambiguous: Vec<Ambiguity>,
    pub(super) notes: Vec<Note>,
    pub(super) unjudged: Vec<Skipped>,
}

impl Direct {
    pub(super) fn doubt(&mut self, doubt: Doubt, candidates: Vec<Candidate>) {
        self.ambiguous.push(Ambiguity { doubt, candidates });
    }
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
        let result = self.rules(subject, explicit, passed);
        let unjudged = std::mem::replace(&mut self.unjudged, outer);
        result.map(|direct| Direct { unjudged, ..direct })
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
            Some(Err(candidates)) => {
                let mut direct = Direct::default();
                direct.doubt(Doubt::Ref(name.to_string()), candidates);
                direct
            }
            _ => Direct::default(),
        };
        let direct = Rc::new(direct);
        self.direct.insert(key, Rc::clone(&direct));
        Ok(direct)
    }

    /// Rules 2 to 5, in their order. Rule 1 is [`Self::find`] and [`Self::direct_of`].
    fn rules(&mut self, subject: &Subject, caller: &[&str], passed: &[String]) -> Result<Direct> {
        let mut direct = Direct::default();
        // Rule 2: explicit bases are the whole list.
        if let Some(explicit) = self.explicit_bases(subject, caller)? {
            self.explicit(subject, &explicit, &mut direct)?;
            return Ok(direct);
        }
        // Rule 3: the source, from the reflog.
        let source = self.source(subject)?;
        // Rule 4: the merges of R.
        let merges = self.merges(subject, &source)?;
        match &source {
            // A source that R was moved off, and that still has the commit R started at, is a
            // doubt: R may have been rebased away from it. So is one that R was moved past.
            Source::Branch(start)
                if self.moved_off(subject, start)? || self.moved_onto(subject, start)? =>
            {
                let candidates = self.moved_off_candidates(subject, &start.name, passed)?;
                direct.doubt(Doubt::Source, candidates);
            }
            Source::Branch(start) => {
                let wanted = Wanted {
                    name: &start.name,
                    reason: Reason::CreatedFrom,
                    position: 0,
                };
                self.link(subject, &wanted, &mut direct)?;
            }
            // Rule 5: without a source from the reflog.
            Source::Unsaid | Source::Gone(_) => {
                self.without_reflog(subject, passed, &mut direct)?;
            }
        }
        if let Source::Gone(start) = &source {
            self.gone_source(subject, start, &mut direct)?;
        }
        self.join(subject, merges, &mut direct)?;
        Ok(direct)
    }

    /// The source `name` that R was moved off, and what rule 5 would take instead.
    fn moved_off_candidates(
        &mut self,
        subject: &Subject,
        name: &str,
        passed: &[String],
    ) -> Result<Vec<Candidate>> {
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
        Ok(candidates)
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
                    (Speaks::One(found), Some(fork)) => {
                        let mut link = found.link(fork, reason, 0);
                        link.tips = tips;
                        direct.links.push(link);
                    }
                    (Speaks::Diverged(candidates), _) => {
                        direct.doubt(Doubt::Ref(name), candidates);
                    }
                    _ => direct
                        .notes
                        .push(Note::NoCommonHistory { name: Some(name) }),
                }
            }
            Chosen::Ambiguous(candidates) => direct.doubt(Doubt::Source, candidates),
            Chosen::Nothing => direct.notes.push(Note::NoCommonHistory { name: None }),
        }
        Ok(())
    }
}
