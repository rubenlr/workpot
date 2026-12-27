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
//! Rewritten parent: it counts with its earlier tips that an amend or a rebase replaced, but with
//! no commit that a reset or another forced move took off it.
//!
//! Finished parent: the base becomes the base of the parent, and the fork commit stays the last
//! commit that R shares with the parent.
//!
//! Created from: comes from the reflog. It is a hint for ties and directions only.

mod answer;
mod commits; // What the rules ask of the history: unlanded commits and fork commits.
mod direction; // Rule 5.
mod explicit; // Rule 2.
mod finished; // Whether a branch is finished.
mod nearest; // Rule 6.
mod parents; // Rule 4, and the order of rules 4 to 6.
mod reflogs; // Rewritten parent, and created from.
mod subject; // What R is.
mod targets; // Rules 3 and 7.

pub use answer::{Answer, Base, Candidate, Found, Kinship, Reason, Setting, TieBreak};

use crate::branches::{Branches, LocalBranch, RemoteBranch, Skipped};
use crate::landed::{Checker, Proof};
use crate::refs::{HEADS, REMOTES, remote_branches, remotes};
use crate::repo::Repo;
use crate::unattended::printable;
use crate::{Error, Oid, Result};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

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
    reflogs: HashMap<String, Rc<reflogs::BranchReflog>>,
    proofs: HashMap<Oid, Option<Proof>>,
    /// R and the finished parents on the way to here: none of them is a base.
    passed: Vec<String>,
    unjudged: Vec<Skipped>,
}

impl<'a> Finder<'a> {
    /// # Errors
    ///
    /// When the refs cannot be read.
    pub fn new(repo: &'a Repo, branches: &'a Branches) -> Result<Self> {
        let remote_names = remotes(repo)?;
        let (remote_branches, defaults) = remote_branches(repo, &remote_names)?;
        let groups = unprotected_groups(branches, &remote_branches);
        Ok(Self {
            repo,
            branches,
            remote_branches,
            defaults,
            groups,
            checker: None,
            unlanded: HashMap::new(),
            reflogs: HashMap::new(),
            proofs: HashMap::new(),
            passed: Vec::new(),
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
        // Rule 1: a protected branch has no base.
        let answer = if protected {
            Answer::Protected
        } else {
            self.passed = subject.name.iter().cloned().collect();
            self.decide(&subject, explicit)?
        };
        Ok(Found {
            branch,
            tip: subject.tip,
            answer,
            unjudged: std::mem::take(&mut self.unjudged),
        })
    }

    /// Rules 2 to 7.
    fn decide(&mut self, subject: &Subject, explicit: Option<&str>) -> Result<Answer> {
        // Rule 2: an explicit base names the base.
        if let Some((name, by)) = self.explicit_base(subject, explicit)? {
            return self.explicit(subject, &name, by);
        }
        // Rules 4 to 6: the parent. Rule 3, the target, is only asked for when rule 7 or the
        // candidates of rule 6 need it.
        match self.parent(subject)? {
            Some(answer) => Ok(answer),
            // Rule 7: without a parent, the base is the target.
            None => self.target(subject),
        }
    }

    /// Finished parent: the answer for R is the base of the parent, and the fork commit stays
    /// the last commit that R shares with the parent. `catchup` needs both, or it replays the
    /// commits of the parent again.
    fn past_finished(&mut self, own: &Subject, parent: &str, fork: Oid) -> Result<Answer> {
        self.passed.push(parent.to_string());
        let answer = match self.parent_ref(own, parent)? {
            Ok((refname, tip)) => {
                let subject = self.subject_of(parent, &refname, tip);
                self.decide(&subject, None)?
            }
            // The remotes do not agree on what the parent is, so neither is its base known.
            Err(candidates) => Answer::Ambiguous(candidates),
        };
        Ok(match answer {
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

    fn local_branch(&self, name: &str) -> Option<&'a LocalBranch> {
        self.branches
            .local
            .iter()
            .find(|branch| branch.name == name)
    }

    /// The remote-tracking branch with this full ref name.
    fn tracking(&self, refname: &str) -> Option<&RemoteBranch> {
        self.remote_branches
            .iter()
            .find(|branch| remote_refname(branch) == refname)
    }

    fn group(&self, name: &str) -> Option<&Group> {
        let at = self
            .groups
            .binary_search_by(|(other, _)| other.as_str().cmp(name));
        at.ok().map(|at| &self.groups[at].1)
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

/// Every branch that is not protected, sorted by name, as [`Finder::group`] needs it.
fn unprotected_groups(branches: &Branches, remote: &[RemoteBranch]) -> Vec<(String, Group)> {
    let mut groups = BTreeMap::<String, Group>::new();
    for branch in &branches.local {
        groups.entry(branch.name.clone()).or_default().local = Some(branch.tip);
    }
    for branch in remote {
        let group = groups.entry(branch.name.clone()).or_default();
        group.remotes.push(branch.clone());
    }
    groups.retain(|name, _| !branches.is_protected(name));
    groups.into_iter().collect()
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
