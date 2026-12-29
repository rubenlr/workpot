//! Which branches are worked on, and in which order: each one after all its bases, the joined
//! ones too, and those that are only reached through branches that are not worked on.

use super::super::plan::Skip;
use crate::base::{Answer, Choice, Finder, Found};
use crate::branches::{Branches, LocalBranch, RemoteBranch};
use crate::leftovers::{self, Label};
use crate::refs::{HEADS, REMOTES, remotes, split_remote};
use crate::repo::{Repo, stdout_of};
use crate::{Error, Oid, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Why a branch is not worked on, which is no failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Excluded {
    Protected,
    /// Its work has landed.
    Finished,
    /// It has no commits that have not landed.
    NoWork,
    /// All of those are by other authors: a branch that was checked out for a review.
    Others,
}

/// A branch that is not part of the run: `left_alone` in JSON, "left out" in the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftAlone {
    pub name: String,
    pub why: Excluded,
}

/// A branch that the run works on, or skips with a reason.
pub(super) struct Candidate {
    pub(super) name: String,
    pub(super) start: Oid,
    /// Its bases, and the commands that settle their doubts.
    pub(super) found: Option<(Found, Vec<Vec<Choice>>)>,
    /// The names of all branches below it.
    pub(super) under: BTreeSet<String>,
    /// The branches that are each other's base, it among them.
    pub(super) cycle: Vec<String>,
    /// Why it cannot be judged.
    pub(super) blocked: Option<Skip>,
}

/// The addresses that the user commits with.
struct Me {
    emails: Vec<String>,
    mailmap: git2::Mailmap,
}

impl Me {
    fn of(repo: &Repo) -> Result<Self> {
        let mut emails: Vec<String> = repo
            .config(r"^(user|author)\.email$")?
            .into_iter()
            .map(|(_, value)| value)
            .collect();
        // What git would write now, which the environment can set.
        let printed = stdout_of(repo.git().args(["var", "GIT_AUTHOR_IDENT"]))?;
        let ident = String::from_utf8_lossy(&printed);
        if let Some((_, rest)) = ident.rsplit_once('<')
            && let Some((email, _)) = rest.split_once('>')
        {
            emails.push(email.to_string());
        }
        Ok(Self {
            emails,
            mailmap: repo.history().mailmap()?,
        })
    }

    fn wrote(&self, author: &git2::Signature<'_>) -> Result<bool> {
        let mapped = self.mailmap.resolve_signature(author)?;
        Ok([author.email_bytes(), mapped.email_bytes()]
            .iter()
            .any(|found| {
                self.emails
                    .iter()
                    .any(|mine| found.eq_ignore_ascii_case(mine.as_bytes()))
            }))
    }

    /// Whether any of `commits` is the user's: written by them, or with `committed` also
    /// committed by them, as after a cherry-pick. A merge of theirs does not count while others
    /// wrote the rest: catching up a branch once makes one.
    fn has_work_in(&self, repo: &Repo, commits: &[Oid], committed: bool) -> Result<bool> {
        let history = repo.history();
        let (mut mine_merged, mut others) = (false, false);
        for &commit in commits {
            let commit = history.find_commit(commit)?;
            let mine = self.wrote(&commit.author())?
                || (committed && commit.parent_count() == 1 && self.wrote(&commit.committer())?);
            match (commit.parent_count() > 1, mine) {
                (false, true) => return Ok(true),
                (false, false) => others = true,
                (true, mine) => mine_merged |= mine,
            }
        }
        Ok(mine_merged && !others)
    }
}

/// The branches to work on, in their order, and those that are left alone.
pub(super) fn candidates(
    repo: &Repo,
    branches: &Branches,
    before: &[RemoteBranch],
) -> Result<(Vec<Candidate>, Vec<LeftAlone>)> {
    let listing = leftovers::list(repo, branches);
    let me = Me::of(repo)?;
    let mut found: BTreeMap<String, Candidate> = BTreeMap::new();
    let mut left_alone = Vec::new();
    let mut leave = |name: &str, why| {
        left_alone.push(LeftAlone {
            name: name.to_string(),
            why,
        });
    };
    let mut unsure: HashMap<&str, &str> = HashMap::new();
    for one in listing.skipped.iter().chain(&listing.unchecked) {
        unsure.insert(&one.name, &one.reason);
    }
    let sorter = Sorter {
        repo,
        branches,
        me,
        labels: listing
            .branches
            .iter()
            .map(|one| (one.name.as_str(), one.label))
            .collect(),
    };
    for branch in &branches.local {
        let name = branch.name.as_str();
        if branches.is_protected(name) {
            leave(name, Excluded::Protected);
        } else if let Some(reason) = unsure.remove(name) {
            found.insert(name.to_string(), unjudged(branch, reason));
        } else if let Some(why) = sorter.excluded(branch)? {
            leave(name, why);
        } else {
            found.insert(name.to_string(), candidate(name, branch.tip));
        }
    }
    // A ref that could not even be read.
    for (name, reason) in unsure {
        let mut candidate = candidate(name, Oid::ZERO_SHA1);
        candidate.blocked = Some(Skip::Unjudged(reason.to_string()));
        found.insert(name.to_string(), candidate);
    }
    Graph::new(repo, branches, before)?.fill(&mut found);
    left_alone.extend(sorter.take_of_others(&mut found)?);
    left_alone.sort_by(|a, b| a.name.cmp(&b.name));
    Ok((ordered(found), left_alone))
}

/// What tells whether a branch, which is not protected and could be judged, is open work of the
/// user.
struct Sorter<'a> {
    repo: &'a Repo,
    branches: &'a Branches,
    me: Me,
    labels: HashMap<&'a str, Label>,
}

impl Sorter<'_> {
    /// Why the branch is not open work of the user.
    fn excluded(&self, branch: &LocalBranch) -> Result<Option<Excluded>> {
        let label = self.labels.get(branch.name.as_str());
        if label.is_some_and(|label| label.is_finished()) {
            return Ok(Some(Excluded::Finished));
        }
        let work = self.branches.unlanded(self.repo, branch.tip)?;
        if work.is_empty() {
            return Ok(Some(Excluded::NoWork));
        }
        let mine = self.me.has_work_in(self.repo, &work, false)?;
        Ok((!mine).then_some(Excluded::Others))
    }

    /// Take out the branches whose commits beyond their bases are all of others, such as one
    /// that somebody else started on a branch of the user: the user's commits in it are those of
    /// the base.
    fn take_of_others(
        &self,
        candidates: &mut BTreeMap<String, Candidate>,
    ) -> Result<Vec<LeftAlone>> {
        let mut others = Vec::new();
        for (name, candidate) in candidates.iter() {
            let Some((found, _)) = &candidate.found else {
                continue;
            };
            let Answer::Bases(graph) = &found.answer else {
                continue;
            };
            // What a base was before a rewrite is its own too.
            let below: Vec<Oid> = graph
                .bases
                .iter()
                .flat_map(|base| base.former_tips.iter().copied().chain([base.tip]))
                .filter(|&tip| self.repo.has_commit(tip))
                .collect();
            let mut own = Vec::new();
            'commits: for commit in self.branches.unlanded(self.repo, candidate.start)? {
                for &tip in &below {
                    if self.repo.contains(tip, commit)? {
                        continue 'commits;
                    }
                }
                own.push(commit);
            }
            // Without commits of its own it is judged by all that it has, as before.
            if !own.is_empty() && !self.me.has_work_in(self.repo, &own, true)? {
                others.push(name.clone());
            }
        }
        Ok(others
            .into_iter()
            .map(|name| {
                candidates.remove(&name);
                LeftAlone {
                    name,
                    why: Excluded::Others,
                }
            })
            .collect())
    }
}

fn candidate(name: &str, start: Oid) -> Candidate {
    Candidate {
        name: name.to_string(),
        start,
        found: None,
        under: BTreeSet::new(),
        cycle: Vec::new(),
        blocked: None,
    }
}

fn unjudged(branch: &LocalBranch, reason: &str) -> Candidate {
    let mut candidate = candidate(&branch.name, branch.tip);
    candidate.blocked = Some(Skip::Unjudged(reason.to_string()));
    candidate
}

/// The bases of every branch that is reached from a candidate.
struct Graph<'a> {
    branches: &'a Branches,
    finder: Finder<'a>,
    remotes: Vec<String>,
    /// The names of the direct bases of a branch.
    direct: HashMap<String, Vec<String>>,
    /// The branches, of those only passed through, whose bases cannot be read, and why.
    unreadable: BTreeMap<String, String>,
}

impl<'a> Graph<'a> {
    fn new(repo: &'a Repo, branches: &'a Branches, before: &[RemoteBranch]) -> Result<Self> {
        let mut finder = Finder::new(repo, branches)?;
        finder.remember(before);
        Ok(Self {
            branches,
            finder,
            remotes: remotes(repo)?,
            direct: HashMap::new(),
            unreadable: BTreeMap::new(),
        })
    }

    /// The name of the branch that the ref `refname` is one of.
    fn name_of(&self, refname: &str) -> Option<String> {
        refname
            .strip_prefix(HEADS)
            .map(str::to_string)
            .or_else(|| split_remote(refname, &self.remotes).map(|(_, name)| name.to_string()))
    }

    fn bases_in(&self, found: &Found) -> Vec<(String, String)> {
        let Answer::Bases(graph) = &found.answer else {
            return Vec::new();
        };
        graph
            .bases
            .iter()
            .filter(|base| base.refname.starts_with(HEADS) || base.refname.starts_with(REMOTES))
            .filter_map(|base| Some((self.name_of(&base.refname)?, base.refname.clone())))
            .collect()
    }

    /// Look for the bases of every candidate, and of all that they are built on.
    fn fill(mut self, candidates: &mut BTreeMap<String, Candidate>) {
        let wanted = self.of_candidates(candidates);
        self.follow(wanted);
        for (name, candidate) in candidates.iter_mut() {
            candidate.under = self.under(name);
        }
        block_unreadable(candidates, &self.unreadable);
        self.cycles(candidates);
    }

    /// Look for the bases of every candidate. Gives the refs of those bases.
    fn of_candidates(
        &mut self,
        candidates: &mut BTreeMap<String, Candidate>,
    ) -> Vec<(String, String)> {
        // The refs of branches that are no candidates and still have to be looked at.
        let mut wanted: Vec<(String, String)> = Vec::new();
        for (name, candidate) in candidates.iter_mut() {
            if candidate.start.is_zero() {
                continue;
            }
            let looked = self
                .finder
                .find(&format!("{HEADS}{name}"), &[])
                .and_then(|found| Ok((self.finder.settle(&found)?, found)));
            match looked {
                Ok((choices, found)) => {
                    let bases = self.bases_in(&found);
                    if let Answer::Bases(graph) = &found.answer {
                        candidate.cycle = graph.unordered.iter().flatten().cloned().collect();
                        candidate.cycle.sort_unstable();
                        candidate.cycle.dedup();
                    }
                    self.direct
                        .insert(name.clone(), bases.iter().map(|b| b.0.clone()).collect());
                    wanted.extend(bases);
                    candidate.found = Some((found, choices));
                }
                Err(e) => candidate.blocked = Some(Skip::Unjudged(e.to_string())),
            }
        }
        wanted
    }

    /// Look for the bases of the branches that are no candidates, and of theirs.
    fn follow(&mut self, mut wanted: Vec<(String, String)>) {
        while let Some((name, refname)) = wanted.pop() {
            if self.direct.contains_key(&name) || self.branches.is_protected(&name) {
                continue;
            }
            let local = self.branches.local.iter().any(|b| b.name == name);
            let revision = if local {
                format!("{HEADS}{name}")
            } else {
                refname
            };
            let bases = match self.finder.find(&revision, &[]) {
                Ok(found) => self.bases_in(&found),
                // One that the fetch has pruned stays where it was: nothing has to come first.
                Err(Error::UnknownRevision(_)) => Vec::new(),
                Err(e) => {
                    self.unreadable.insert(name.clone(), e.to_string());
                    Vec::new()
                }
            };
            self.direct
                .insert(name, bases.iter().map(|b| b.0.clone()).collect());
            wanted.extend(bases);
        }
    }

    /// All branches that `name` is built on. It is one of them when the bases go in a circle.
    fn under(&self, name: &str) -> BTreeSet<String> {
        let mut under = BTreeSet::new();
        let mut open = vec![name.to_string()];
        let mut seen = HashSet::new();
        while let Some(next) = open.pop() {
            if !seen.insert(next.clone()) {
                continue;
            }
            for base in self.direct.get(&next).into_iter().flatten() {
                under.insert(base.clone());
                open.push(base.clone());
            }
        }
        under
    }

    /// Name the circles that only the graph of all branches shows.
    fn cycles(&self, candidates: &mut BTreeMap<String, Candidate>) {
        for (name, candidate) in candidates.iter_mut() {
            if !candidate.under.contains(name) {
                continue;
            }
            candidate.cycle.extend(
                candidate
                    .under
                    .iter()
                    .filter(|other| self.under(other).contains(name))
                    .cloned(),
            );
            candidate.cycle.sort_unstable();
            candidate.cycle.dedup();
        }
    }
}

/// Skip what is built on a branch whose bases cannot be read: what it is built on is not all
/// known, so nor is what has to come before it.
fn block_unreadable(
    candidates: &mut BTreeMap<String, Candidate>,
    unreadable: &BTreeMap<String, String>,
) {
    for candidate in candidates.values_mut() {
        let unknown = unreadable
            .iter()
            .find(|(below, _)| candidate.under.contains(*below));
        if let (None, Some((below, why))) = (&candidate.blocked, unknown) {
            candidate.blocked = Some(Skip::Unjudged(format!(
                "the bases of {below}, which it is built on, cannot be read: {why}"
            )));
        }
    }
}

/// Each after all candidates below it, and by name otherwise.
fn ordered(mut waiting: BTreeMap<String, Candidate>) -> Vec<Candidate> {
    let mut ordered = Vec::new();
    while !waiting.is_empty() {
        let ready = waiting.values().find(|candidate| {
            candidate.under.iter().all(|below| {
                *below == candidate.name
                    || !waiting.contains_key(below)
                    // Each other's base: neither waits for the other.
                    || waiting[below].under.contains(&candidate.name)
            })
        });
        // There always is one: what is left of circles is skipped either way.
        let Some(next) = ready
            .or_else(|| waiting.values().next())
            .map(|candidate| candidate.name.clone())
        else {
            break;
        };
        ordered.extend(waiting.remove(&next));
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    // `git` gives no such error for the bases of a branch and not for those built on it.
    #[test]
    fn what_is_built_on_a_branch_whose_bases_cannot_be_read_is_blocked() {
        let mut candidates = BTreeMap::new();
        for (name, under) in [("above", "passed"), ("beside", "main")] {
            let mut one = candidate(name, Oid::ZERO_SHA1);
            one.under.insert(under.to_string());
            candidates.insert(name.to_string(), one);
        }
        let unreadable = BTreeMap::from([("passed".to_string(), "broken".to_string())]);

        block_unreadable(&mut candidates, &unreadable);

        let why = "the bases of passed, which it is built on, cannot be read: broken";
        assert_eq!(
            candidates["above"].blocked,
            Some(Skip::Unjudged(why.to_string()))
        );
        assert_eq!(candidates["beside"].blocked, None);
    }
}
