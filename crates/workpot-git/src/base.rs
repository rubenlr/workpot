//! Finds the base of a branch or commit R: the branch that R is built on, and the fork commit,
//! after which the work of R begins. It only reads, and it never uses the network.
//!
//! A wrong base makes a later rebase drop or repeat commits. Where two readings are possible, the
//! answer is [`Answer::Ambiguous`]. The rules, in their order:
//!
//! 1. A protected branch has no base.
//! 2. An explicit base, `branch.<name>.base` or else the one of the caller, names the base. A name
//!    that is a target means the branch on a remote, any other name the local branch first.
//! 3. The target T with the fewest commits in `T..R`. One branch on several remotes is the one
//!    that contains the others, else that of `upstream`, of the own upstream, of `origin`. On a
//!    tie between targets: the one that R was created from, else the default branch.
//! 4. A possible parent is a branch that is not protected and has unlanded commits of the
//!    first-parent chain of R, or R was created from it and shares any unlanded commit. All refs
//!    of one branch name are one branch. Those with the name of R are R itself.
//! 5. For each one, the first that holds: it was created from R: no parent. It contains R: no
//!    parent (only some of its tips do: unknown). R was created from it, or contains it: parent.
//!    It is finished and R is not: parent. Else unknown.
//!    One that R contains only through a merge does not count as a parent beside a branch of the
//!    first-parent chain that R was created from, and is unknown beside any other such parent: it
//!    can be a sibling that was merged into R.
//! 6. The parent with the fewest unlanded commits of R that it lacks. Ambiguous when an unknown
//!    branch is nearer, when there is only an unknown one, and on a tie that R's creation does not
//!    settle.
//! 7. Without a parent, the base is the target of rule 3.
//!
//! A parent that was rewritten counts with its earlier tips that an amend or a rebase replaced,
//! but with no commit that a reset or another forced move took off it. A finished parent hands on
//! its own base, and the fork commit stays the last commit that R shares with it.
//!
//! "Created from" comes from the reflog. It is a hint for ties and directions only.

mod explicit;
mod finished;
mod history;
mod parents;
mod targets;

use crate::branches::{Branches, LocalBranch, RemoteBranch, Skipped};
use crate::landed::{Checker, Proof};
use crate::refs::{HEADS, REMOTES, remote_branches, remotes};
use crate::repo::Repo;
use crate::unattended::printable;
use crate::{Error, Oid, Result};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// Who named an explicit base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// `branch.<name>.base` in the git config.
    Config,
    Caller,
}

/// What settled a tie between two targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TieBreak {
    CreatedFrom,
    DefaultBranch,
}

/// Why a parent is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kinship {
    /// The reflog says that R was created from it.
    CreatedFrom,
    /// R contains it, as it is or as it was before an amend or a rebase.
    Contained,
    /// Its work landed, and that of R did not.
    Finished,
}

/// Which rule gave the base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Explicit(Setting),
    /// The nearest target.
    Target,
    /// Several targets are equally near.
    Tie(TieBreak),
    Parent(Kinship),
}

#[derive(Debug, Clone)]
pub struct Base {
    /// The short name, such as `feature/parser` or `origin/main`.
    pub name: String,
    /// The full ref name. A local branch or a remote-tracking one.
    pub refname: String,
    pub tip: Oid,
    /// The last commit that R shares with its parent or with the base. What follows it is the work
    /// of R.
    pub fork: Oid,
    pub reason: Reason,
    /// Finished parents that were passed over, the nearest first. The reason is then that of the
    /// base of the last one.
    pub finished: Vec<String>,
}

/// A branch that could be the base.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub name: String,
    pub refname: String,
    /// The fork commit that it would give. `None` without a common history.
    pub fork: Option<Oid>,
}

#[derive(Debug, Clone)]
pub enum Answer {
    Base(Base),
    /// The rules cannot tell. Setting an explicit base settles it.
    Ambiguous(Vec<Candidate>),
    /// R is a protected branch: it has no base.
    Protected,
    /// The explicit base names no branch.
    ExplicitGone {
        name: String,
        by: Setting,
    },
    /// The explicit base is R itself.
    ExplicitItself {
        name: String,
        by: Setting,
    },
    /// Explicit bases of finished branches lead back to one that was passed already.
    Cycle(Vec<String>),
    /// No common history with the base.
    NoCommonHistory,
}

#[derive(Debug)]
pub struct Found {
    /// The name of R, when it is a local branch: the one that `branch.<name>.base` is for.
    pub branch: Option<String>,
    pub tip: Oid,
    pub answer: Answer,
    /// Branches that could not be judged. With one of them the answer is less certain.
    pub unjudged: Vec<Skipped>,
}

/// What a base is looked for.
#[derive(Debug, Clone)]
struct Subject {
    tip: Oid,
    /// The name of the branch, without a remote. `None` for a commit.
    name: Option<String>,
    /// A local branch: it has a config and a reflog of its own.
    local: bool,
    /// The remote of the own upstream, or of the remote branch.
    remote: Option<String>,
}

/// All refs of one branch name: the local branch and the remote ones.
#[derive(Debug, Default, Clone)]
struct Group {
    local: Option<Oid>,
    remotes: Vec<RemoteBranch>,
}

/// Finds bases in one repository. What it reads is kept, so use one for all refs, and make a new
/// one after a ref has changed.
pub struct Finder<'a> {
    repo: &'a Repo,
    branches: &'a Branches,
    remote_branches: Vec<RemoteBranch>,
    /// `(remote, branch)` of the `HEAD` of each remote.
    defaults: Vec<(String, String)>,
    /// Every branch that is not protected, by name.
    groups: Vec<(String, Group)>,
    checker: Option<Checker<'a>>,
    unlanded: HashMap<Oid, Rc<HashSet<Oid>>>,
    histories: HashMap<String, Rc<history::History>>,
    proofs: HashMap<Oid, Option<Proof>>,
    unjudged: Vec<Skipped>,
}

impl<'a> Finder<'a> {
    /// # Errors
    ///
    /// When the refs cannot be read.
    pub fn new(repo: &'a Repo, branches: &'a Branches) -> Result<Self> {
        let remote_names = remotes(repo)?;
        let (remote_branches, defaults) = remote_branches(repo, &remote_names)?;
        let mut groups = std::collections::BTreeMap::<String, Group>::new();
        for branch in &branches.local {
            groups.entry(branch.name.clone()).or_default().local = Some(branch.tip);
        }
        for branch in &remote_branches {
            let group = groups.entry(branch.name.clone()).or_default();
            group.remotes.push(branch.clone());
        }
        groups.retain(|name, _| !branches.is_protected(name));
        Ok(Self {
            repo,
            branches,
            remote_branches,
            defaults,
            groups: groups.into_iter().collect(),
            checker: None,
            unlanded: HashMap::new(),
            histories: HashMap::new(),
            proofs: HashMap::new(),
            unjudged: Vec::new(),
        })
    }

    /// The base of `revision`: a branch, a remote branch or any commit, as git reads it. `HEAD` is
    /// the current branch. `explicit` is a base that the caller knows, such as the target of a
    /// merge request; the config of the branch wins over it.
    ///
    /// # Errors
    ///
    /// When `revision` names no commit, and when the history of R cannot be read.
    pub fn find(&mut self, revision: &str, explicit: Option<&str>) -> Result<Found> {
        self.unjudged.clear();
        let subject = self.subject(revision)?;
        let branch = subject.name.clone().filter(|_| subject.local);
        let protected = subject
            .name
            .as_deref()
            .is_some_and(|name| self.branches.is_protected(name));
        let answer = if protected {
            Answer::Protected
        } else {
            let mut passed: Vec<String> = subject.name.iter().cloned().collect();
            self.decide(&subject, explicit, &mut passed)?
        };
        Ok(Found {
            branch,
            tip: subject.tip,
            answer,
            unjudged: std::mem::take(&mut self.unjudged),
        })
    }

    /// Rules 2 to 7. `passed` holds R and the finished parents on the way to here: none of them
    /// is a base.
    fn decide(
        &mut self,
        subject: &Subject,
        explicit: Option<&str>,
        passed: &mut Vec<String>,
    ) -> Result<Answer> {
        if let Some((name, by)) = self.explicit_base(subject, explicit)? {
            return self.explicit(subject, &name, by, passed);
        }
        match self.parent(subject, passed)? {
            Some(answer) => Ok(answer),
            None => self.target(subject),
        }
    }

    /// The answer for R when `parent` is finished: the base of the parent, and the fork commit of
    /// R with the parent.
    fn past_finished(
        &mut self,
        parent: &str,
        fork: Oid,
        passed: &mut Vec<String>,
    ) -> Result<Answer> {
        passed.push(parent.to_string());
        let subject = self.subject_of(parent)?;
        Ok(match self.decide(&subject, None, passed)? {
            Answer::Base(mut base) => {
                base.fork = fork;
                base.finished.insert(0, parent.to_string());
                Answer::Base(base)
            }
            Answer::Ambiguous(mut candidates) => {
                for candidate in &mut candidates {
                    candidate.fork = Some(fork);
                }
                Answer::Ambiguous(candidates)
            }
            other => other,
        })
    }

    /// A finished parent, as the R of its own base.
    fn subject_of(&self, name: &str) -> Result<Subject> {
        let group = self.group(name);
        if let Some(tip) = group.and_then(|group| group.local) {
            return Ok(self.local_subject(name, tip));
        }
        let branch = group
            .and_then(|group| group.remotes.first())
            .ok_or_else(|| Error::UnknownRevision(printable(name)))?;
        Ok(Subject {
            tip: branch.tip,
            name: Some(name.to_string()),
            local: false,
            remote: Some(branch.remote.clone()),
        })
    }

    fn local_subject(&self, name: &str, tip: Oid) -> Subject {
        let remote = self
            .local_branch(name)
            .and_then(|branch| self.branches.own_upstream(branch))
            .map(|upstream| upstream.remote.clone());
        Subject {
            tip,
            name: Some(name.to_string()),
            local: true,
            remote,
        }
    }

    /// R, as git reads `revision`.
    fn subject(&self, revision: &str) -> Result<Subject> {
        let unknown = |_| Error::UnknownRevision(printable(revision));
        let history = self.repo.history();
        let (object, reference) = history.revparse_ext(revision).map_err(unknown)?;
        let tip = object.peel_to_commit().map_err(unknown)?.id();
        // `HEAD` and `origin/HEAD` name another ref.
        let refname = reference.and_then(|reference| {
            let target = reference.symbolic_target().ok().flatten();
            let named = reference.name().ok();
            target.map(str::to_string).or(named.map(str::to_string))
        });
        let commit = Subject {
            tip,
            name: None,
            local: false,
            remote: None,
        };
        let Some(refname) = refname else {
            return Ok(commit);
        };
        if let Some(name) = refname.strip_prefix(HEADS) {
            return Ok(self.local_subject(name, tip));
        }
        let remote_branch = self
            .remote_branches
            .iter()
            .find(|branch| remote_refname(branch) == refname);
        Ok(remote_branch.map_or(commit, |branch| Subject {
            tip,
            name: Some(branch.name.clone()),
            local: false,
            remote: Some(branch.remote.clone()),
        }))
    }

    fn local_branch(&self, name: &str) -> Option<&'a LocalBranch> {
        self.branches
            .local
            .iter()
            .find(|branch| branch.name == name)
    }

    fn group(&self, name: &str) -> Option<&Group> {
        let at = self
            .groups
            .binary_search_by(|(other, _)| other.as_str().cmp(name));
        at.ok().map(|at| &self.groups[at].1)
    }

    /// The commits that `tip` reaches and no target does.
    fn unlanded(&mut self, tip: Oid) -> Result<Rc<HashSet<Oid>>> {
        if let Some(known) = self.unlanded.get(&tip) {
            return Ok(Rc::clone(known));
        }
        let commits = self.branches.unlanded(self.repo, tip)?;
        let commits = Rc::new(commits.into_iter().collect::<HashSet<_>>());
        self.unlanded.insert(tip, Rc::clone(&commits));
        Ok(commits)
    }

    /// Whether `tip` is `commit` or has it in its history.
    fn contains(&self, tip: Oid, commit: Oid) -> Result<bool> {
        Ok(tip == commit || self.repo.history().graph_descendant_of(tip, commit)?)
    }

    /// The last commit of R that the branch with `tips` has too. With several merge bases, the
    /// one that leaves the fewest unlanded commits after it, then the fewest commits.
    fn fork(&mut self, tip: Oid, tips: &[Oid]) -> Result<Option<Oid>> {
        let history = self.repo.history();
        let mut bases = Vec::new();
        for other in tips {
            match history.merge_bases(*other, tip) {
                Ok(found) => bases.extend(found.iter().copied()),
                Err(e) if e.code() == git2::ErrorCode::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        bases.sort_unstable();
        bases.dedup();
        if let [base] = bases[..] {
            return Ok(Some(base));
        }
        let mut best = None;
        for base in bases {
            let left = self.branches.walk_unlanded(self.repo, tip, Some(base))?;
            let after = self.repo.history().graph_ahead_behind(tip, base)?.0;
            let key = (left.len(), after, base);
            if best.is_none_or(|best| key < best) {
                best = Some(key);
            }
        }
        Ok(best.map(|(_, _, base)| base))
    }

    /// Say that `name` could not be judged.
    fn not_judged(&mut self, name: &str, error: &Error) {
        let reason = printable(&error.to_string());
        log::warn!("cannot judge {}: {reason}", printable(name));
        self.unjudged.push(Skipped {
            name: name.to_string(),
            reason,
        });
    }
}

fn remote_refname(branch: &RemoteBranch) -> String {
    format!("{REMOTES}{}/{}", branch.remote, branch.name)
}

/// `refs/heads/feat` as `feat`, `refs/remotes/origin/feat` as `origin/feat`.
fn short_name(refname: &str) -> &str {
    refname
        .strip_prefix(HEADS)
        .or_else(|| refname.strip_prefix(REMOTES))
        .unwrap_or(refname)
}

fn candidate(refname: String, fork: Option<Oid>) -> Candidate {
    Candidate {
        name: short_name(&refname).to_string(),
        refname,
        fork,
    }
}
