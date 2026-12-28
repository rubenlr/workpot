//! Rule 7: the order of the bases, which of them are top bases, and what those are behind.
//!
//! X is below Y when X is a base of Y, directly or through others, and the default branch is
//! below every other target. Bases below others come first. Those that are not below each other:
//! targets, then the source, then the joined ones in the order of their merges. Branches that are
//! each other's base have no order.

use super::link::Link;
use super::{Ambiguity, Base, Behind, Doubt, Finder, Graph, Subject, short_name};
use crate::Result;
use std::collections::{BTreeSet, VecDeque};

/// What is below one base.
#[derive(Default)]
struct Below {
    names: BTreeSet<String>,
    /// Doubts about the bases of a branch on the way down.
    doubts: Vec<Ambiguity>,
}

impl Finder<'_> {
    pub(super) fn graph(&mut self, subject: &Subject, explicit: &[&str]) -> Result<Graph> {
        let mut path: Vec<String> = subject.name.iter().cloned().collect();
        let direct = self.direct(subject, explicit, &path)?;
        let direct = self.without_finished(subject, &direct, &mut path)?;
        let links = &direct.links;
        let mut below = Vec::new();
        for link in links {
            below.push(self.below(subject, &link.branch)?);
        }
        let layers = Layers::new(links, &below);
        let mut ambiguous = direct.ambiguous.clone();
        ambiguous.extend(self.order_doubts(subject, links, &below));
        Ok(Graph {
            bases: self.bases(&layers)?,
            ambiguous,
            unordered: unordered(subject, &below, &layers),
            notes: direct.notes,
        })
    }

    /// The names of the branches below `name`. R ends the way down.
    fn below(&mut self, subject: &Subject, name: &str) -> Result<Below> {
        let default = self
            .default_name(subject.remote.as_deref())
            .map(str::to_string);
        let mut below = Below::default();
        let mut queue = VecDeque::from([name.to_string()]);
        let mut seen = BTreeSet::from([name.to_string()]);
        while let Some(branch) = queue.pop_front() {
            let next = if self.is_target(&branch) {
                default.iter().filter(|d| **d != branch).cloned().collect()
            } else if self.branches.is_protected(&branch) {
                Vec::new()
            } else {
                self.bases_of(subject, &branch, &mut below.doubts)?
            };
            below.names.extend(next.iter().cloned());
            queue.extend(
                next.into_iter()
                    .filter(|l| Some(l) != subject.name.as_ref() && seen.insert(l.clone())),
            );
        }
        Ok(below)
    }

    /// The names of the bases of `branch`, which is neither a target nor protected.
    fn bases_of(
        &mut self,
        subject: &Subject,
        branch: &str,
        doubts: &mut Vec<Ambiguity>,
    ) -> Result<Vec<String>> {
        let mut path = vec![branch.to_string()];
        let direct = self.direct_of(branch, subject.remote.as_deref(), &path)?;
        let theirs = self.without_finished(subject, &direct, &mut path)?;
        doubts.extend(theirs.ambiguous);
        Ok(theirs.links.into_iter().map(|link| link.branch).collect())
    }

    /// Where the bases of a base are not clear, another base of R may be below it.
    fn order_doubts(&self, subject: &Subject, links: &[Link], below: &[Below]) -> Vec<Ambiguity> {
        let mut doubts = Vec::new();
        for (link, below) in links.iter().zip(below) {
            let open = |name: &str| {
                Some(name) != subject.name.as_deref()
                    && name != link.branch
                    && !below.names.contains(name)
                    && links.iter().any(|other| other.branch == name)
            };
            let unclear = below.doubts.iter().find(|doubt| {
                doubt
                    .candidates
                    .iter()
                    .any(|c| open(&self.branch_name(&c.refname)))
            });
            if let Some(doubt) = unclear {
                doubts.push(Ambiguity {
                    doubt: Doubt::Order(link.branch.clone()),
                    candidates: doubt.candidates.clone(),
                });
            }
        }
        doubts
    }

    /// In the order of rule 7.
    fn bases(&mut self, layers: &Layers<'_>) -> Result<Vec<Base>> {
        self.merge_order(layers)
            .into_iter()
            .map(|at| self.base(layers, at))
            .collect()
    }

    /// Bases below others first. Those that are not below each other: targets, then the source,
    /// then the joined ones in the order of their merges.
    fn merge_order(&self, layers: &Layers<'_>) -> Vec<usize> {
        let mut left: Vec<usize> = (0..layers.links.len()).collect();
        left.sort_by_key(|at| {
            let link = &layers.links[*at];
            (
                !self.is_target(&link.branch),
                link.joined,
                link.position,
                link.branch.clone(),
            )
        });
        let mut order = Vec::new();
        while !left.is_empty() {
            let next = left
                .iter()
                .position(|at| {
                    layers
                        .strictly_below(*at)
                        .all(|other| !left.contains(&other))
                })
                .unwrap_or(0);
            order.push(left.remove(next));
        }
        order
    }

    /// The base at `at`, with what is below it, whether it is a top base, and what it is behind.
    fn base(&mut self, layers: &Layers<'_>, at: usize) -> Result<Base> {
        let link = &layers.links[at];
        let mut former_tips = link.former_tips.clone();
        let mut replaced_tips = Vec::new();
        // A target is not rewritten.
        if !self.is_target(&link.branch) {
            replaced_tips = self.counted_tips(&link.branch)?.earlier;
            former_tips.extend(replaced_tips.iter().copied());
        }
        let mut behind = Vec::new();
        for other in layers.strictly_below(at) {
            let history = self.repo.history();
            let commits = history
                .graph_ahead_behind(link.tip, layers.links[other].tip)?
                .1;
            if commits > 0 {
                behind.push(Behind {
                    name: layers.name(other),
                    commits,
                });
            }
        }
        Ok(Base {
            name: layers.name(at),
            refname: link.refname.clone(),
            tip: link.tip,
            fork: link.fork,
            reason: link.reason.clone(),
            finished: link.finished.clone(),
            tips: link.tips.clone(),
            former_tips,
            replaced_tips,
            top: layers.is_top(at),
            below: layers
                .strictly_below(at)
                .map(|other| layers.name(other))
                .collect(),
            behind,
        })
    }
}

/// The bases of R, and which of them are below which. They are told apart by their place.
struct Layers<'l> {
    links: &'l [Link],
    under: Vec<Vec<usize>>,
}

impl<'l> Layers<'l> {
    /// `below` says for each of `links` which branches are below it.
    fn new(links: &'l [Link], below: &[Below]) -> Self {
        let under = below
            .iter()
            .enumerate()
            .map(|(at, below)| {
                (0..links.len())
                    .filter(|other| *other != at && below.names.contains(&links[*other].branch))
                    .collect()
            })
            .collect();
        Self { links, under }
    }

    /// The [`Base::name`] of the one at `at`.
    fn name(&self, at: usize) -> String {
        short_name(&self.links[at].refname).to_string()
    }

    /// The bases below `of` that it is not below itself: not each other's base.
    fn strictly_below(&self, of: usize) -> impl Iterator<Item = usize> {
        self.under[of]
            .iter()
            .copied()
            .filter(move |other| !self.under[*other].contains(&of))
    }

    /// Below no other base of R.
    fn is_top(&self, at: usize) -> bool {
        (0..self.links.len()).all(|upper| self.strictly_below(upper).all(|other| other != at))
    }
}

/// The branches that are each other's base: two bases of R, or R and a base.
fn unordered(subject: &Subject, below: &[Below], layers: &Layers<'_>) -> Vec<Vec<String>> {
    let mut unordered = Vec::new();
    for (at, under) in layers.under.iter().enumerate() {
        if let Some(own) = &subject.name
            && below[at].names.contains(own)
        {
            unordered.push(vec![own.clone(), layers.name(at)]);
        }
        let each_other = under
            .iter()
            .filter(|other| **other > at && layers.under[**other].contains(&at));
        unordered.extend(each_other.map(|other| vec![layers.name(at), layers.name(*other)]));
    }
    unordered
}
