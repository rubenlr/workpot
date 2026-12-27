//! Rule 7: the order of the bases, which of them are top bases, and what those are behind.
//!
//! X is below Y when X is a base of Y, directly or through others, and the default branch is
//! below every other target. Bases below others come first. Those that are not below each other:
//! targets, then the source, then the joined ones in the order of their merges. Branches that are
//! each other's base have no order.

use super::direct::{Direct, Link};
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
        let direct = self.replaced(subject, &direct, &mut path)?;
        let links = &direct.links;
        let mut below = Vec::new();
        for link in links {
            below.push(self.below(subject, &link.branch)?);
        }
        let under: Vec<Vec<usize>> = below
            .iter()
            .enumerate()
            .map(|(at, below)| {
                (0..links.len())
                    .filter(|other| *other != at && below.names.contains(&links[*other].branch))
                    .collect()
            })
            .collect();
        let mut ambiguous = direct.ambiguous.clone();
        ambiguous.extend(self.order_doubts(subject, links, &below));
        Ok(Graph {
            bases: self.bases(links, &under)?,
            ambiguous,
            unordered: unordered(subject, links, &below, &under),
            notes: direct.notes,
        })
    }

    /// The names of the branches below `name`. R ends the way down.
    fn below(&mut self, subject: &Subject, name: &str) -> Result<Below> {
        let own = subject.remote.as_deref();
        let default = self.default_name(own).map(str::to_string);
        let mut below = Below::default();
        let mut queue = VecDeque::from([name.to_string()]);
        let mut seen = BTreeSet::from([name.to_string()]);
        while let Some(branch) = queue.pop_front() {
            let next: Vec<String> = if self.is_target(&branch) {
                default.iter().filter(|d| **d != branch).cloned().collect()
            } else if self.branches.is_protected(&branch) {
                Vec::new()
            } else {
                let mut path = vec![branch.clone()];
                let direct = self.direct_of(&branch, own, &path)?;
                let theirs: Direct = self.replaced(subject, &direct, &mut path)?;
                below.doubts.extend(theirs.ambiguous);
                theirs.links.into_iter().map(|link| link.branch).collect()
            };
            for lower in next {
                below.names.insert(lower.clone());
                if Some(&lower) != subject.name.as_ref() && seen.insert(lower.clone()) {
                    queue.push_back(lower);
                }
            }
        }
        Ok(below)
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
    fn bases(&mut self, links: &[Link], under: &[Vec<usize>]) -> Result<Vec<Base>> {
        // Strictly below: not each other's base.
        let lower = |of: usize| {
            under[of]
                .iter()
                .copied()
                .filter(move |other| !under[*other].contains(&of))
        };
        let name = |at: usize| short_name(&links[at].refname).to_string();
        let mut left: Vec<usize> = (0..links.len()).collect();
        left.sort_by_key(|at| {
            let link = &links[*at];
            (
                !self.is_target(&link.branch),
                link.joined,
                link.position,
                link.branch.clone(),
            )
        });
        let mut bases = Vec::new();
        while !left.is_empty() {
            let next = left
                .iter()
                .position(|at| lower(*at).all(|other| !left.contains(&other)))
                .unwrap_or(0);
            let at = left.remove(next);
            let link = &links[at];
            let mut behind = Vec::new();
            for other in lower(at) {
                let history = self.repo.history();
                let commits = history.graph_ahead_behind(link.tip, links[other].tip)?.1;
                if commits > 0 {
                    behind.push(Behind {
                        name: name(other),
                        commits,
                    });
                }
            }
            bases.push(Base {
                name: name(at),
                refname: link.refname.clone(),
                tip: link.tip,
                fork: link.fork,
                reason: link.reason.clone(),
                finished: link.finished.clone(),
                top: (0..links.len()).all(|upper| lower(upper).all(|other| other != at)),
                below: lower(at).map(name).collect(),
                behind,
            });
        }
        Ok(bases)
    }
}

/// The branches that are each other's base: two bases of R, or R and a base.
fn unordered(
    subject: &Subject,
    links: &[Link],
    below: &[Below],
    under: &[Vec<usize>],
) -> Vec<Vec<String>> {
    let name = |at: usize| short_name(&links[at].refname).to_string();
    let mut unordered = Vec::new();
    for at in 0..links.len() {
        if let Some(own) = &subject.name
            && below[at].names.contains(own)
        {
            unordered.push(vec![own.clone(), name(at)]);
        }
        for other in under[at].iter().filter(|other| **other > at) {
            if under[*other].contains(&at) {
                unordered.push(vec![name(at), name(*other)]);
            }
        }
    }
    unordered
}
