//! Finds the bases of a branch or commit R. A base is the branch that R was created from, or one
//! that was merged into R later. For each one it says after which commit the work of R begins,
//! and how the bases are built on each other. It only reads, and it never uses the network.
//!
//! A wrong base makes a later merge or rebase drop, repeat or publish commits. Where two readings
//! are possible, the answer says so: [`Graph::ambiguous`]. The rules, in their order:
//!
//! 1. A protected branch has no base.
//! 2. Explicit bases: `branch.<name>.base`, else those of the caller. The config wins. The values
//!    are the whole list: nothing is added to it. They set only the names, and a finished one is
//!    treated as below. One that no longer exists is said.
//! 3. Source: the branch that R was created from, according to the reflog. It is a base also when
//!    it contains R or has moved on. When R was moved off it since, and it still has the commit
//!    that R was created at, that is a doubt. So it is when a rebase or a reset put R on commits
//!    of another branch that the source does not have, or when R stands on commits of another
//!    target that it neither made nor merged: a feature that was rebased onto a release branch.
//!    A branch that was created anew under the name of a deleted source is not the source.
//! 4. Joined: for each merge commit on the first-parent chain of R that is not in the source, the
//!    branch that was merged: the one with the merged commit on its own first-parent chain. The
//!    message of the merge and the reflog of R settle it when there are several, then a target.
//!    A fast-forward leaves no merge commit: only the reflog of R knows it. A merge of the own
//!    upstream, or of another copy of R, is not a base; what was merged on that side is. Neither
//!    is an open branch that the reflogs say was made from R, directly or through others, such
//!    as a part of the work that was merged back: R is its base. A merged branch that no longer
//!    exists is said, when its work has not landed.
//! 5. Source without a reflog, as in a clone, for a commit or for an old branch:
//!     1. Parent: among the other branches that are not protected, a possible parent has unlanded
//!        commits of the first-parent chain of R on its own one.
//!     2. Direction, the first that holds: it was created from R: no parent. It contains R: no
//!        parent (only some of its tips do: unknown). R contains it: parent, but not when that
//!        is only through a merge: it is a joined one then. It is finished and R is not: parent.
//!        Else unknown.
//!     3. The nearest parent leaves the fewest unlanded commits in R that it does not have.
//!        Ambiguous when a branch of unknown relation is nearer, or when there is only such one.
//!     4. No parent: the target that R left last, with the fewest commits on the first-parent
//!        chain of R that it does not have. On a tie, the default branch.
//! 6. One branch on several remotes counts once: the one that contains the others. If they have
//!    diverged: `upstream`, then the remote of the own upstream, then `origin`.
//! 7. Order: bases below others first. X is below Y when X is a base of Y, directly or through
//!    others, and the default branch is below every other target. Bases that are not below each
//!    other: targets first, then the source, then the joined ones in the order of their merges.
//!    Branches that are each other's base have no order.
//!
//! Rewritten parent: a base counts with its earlier tips that an amend or a rebase replaced, but
//! with no commit that a reset or another forced move took off it.
//!
//! Finished base: it is replaced by its own bases, and the fork commit stays the last commit that
//! R shares with it.
//!
//! Created from: comes from the reflog. Clones and old branches do not have it.

mod answer;
mod commits; // What the rules ask of the history: chains, unlanded commits and fork commits.
mod direct; // Rules 1 to 5 for one branch.
mod explicit; // Rule 2.
mod finished; // Whether a branch is finished.
mod finished_base; // Finished base: its own bases take its place.
mod joined; // Rule 4: the merges of R.
mod link; // One base: its ref and its fork commit. Rewritten parent.
mod merged; // Rule 4: which branch was merged.
mod message; // Rule 4: what a merge commit and a reflog call the merged branch.
mod moved; // Rule 3: a branch that was moved off its source.
mod names; // Rule 6: which ref speaks for a branch name.
mod nearest; // Rule 5.3.
mod order; // Rule 7, top bases and what they are behind.
mod parents; // Rules 5.1 and 5.2, and the order of rules 5.1 to 5.3.
mod reflogs; // Rewritten parent, and created from.
mod settle; // The commands that settle a doubt.
mod source; // Rule 3.
mod subject; // What R is.
mod targets; // Rule 5.4.

pub use answer::{
    Ambiguity, Answer, Base, Behind, Candidate, Doubt, Found, Graph, Note, Reason, Setting, Status,
};
pub use settle::Choice;

use crate::branches::{Branches, LocalBranch, RemoteBranch, Skipped};
use crate::landed::{Checker, Proof};
use crate::refs::{HEADS, REMOTES, remote_branches, remotes};
use crate::repo::Repo;
use crate::unattended::printable;
use crate::{Error, Oid, Result};
use direct::Direct;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use subject::Subject;

/// All refs of one branch name: the local branch and the remote ones.
#[derive(Debug, Default, Clone)]
struct Group {
    local: Option<Oid>,
    remotes: Vec<RemoteBranch>,
}

/// The bases of one branch name, kept by the name and the finished branches passed on the way.
type Kept<T> = HashMap<(String, Vec<String>), Rc<T>>;

/// Finds bases in one repository. What it reads is kept, so use one for all refs, and make a new
/// one after a ref has changed.
pub struct Finder<'a> {
    repo: &'a Repo,
    branches: &'a Branches,
    remote_branches: Vec<RemoteBranch>,
    /// `(remote, branch)` of the `HEAD` of each remote.
    defaults: Vec<(String, String)>,
    /// Every branch by name, the protected ones too.
    groups: BTreeMap<String, Group>,
    /// The branches that only [`Finder::remember`] knows of.
    pruned: HashSet<String>,
    checker: Option<Checker<'a>>,
    unlanded: HashMap<Oid, Rc<HashSet<Oid>>>,
    chains: HashMap<Oid, Rc<HashSet<Oid>>>,
    reflogs: HashMap<String, Rc<reflogs::BranchReflog>>,
    proofs: HashMap<Oid, Option<Proof>>,
    finished: HashMap<String, bool>,
    /// The values of every `branch.*.base`, once read.
    configured: Option<Rc<Vec<(String, String)>>>,
    direct: Kept<Direct>,
    unjudged: Vec<Skipped>,
}

impl<'a> Finder<'a> {
    /// # Errors
    ///
    /// When the refs cannot be read.
    pub fn new(repo: &'a Repo, branches: &'a Branches) -> Result<Self> {
        let remote_names = remotes(repo)?;
        let (remote_branches, defaults) = remote_branches(repo, &remote_names)?;
        let groups = groups(branches, &remote_branches);
        Ok(Self {
            repo,
            branches,
            remote_branches,
            defaults,
            groups,
            pruned: HashSet::new(),
            checker: None,
            unlanded: HashMap::new(),
            chains: HashMap::new(),
            reflogs: HashMap::new(),
            proofs: HashMap::new(),
            finished: HashMap::new(),
            configured: None,
            direct: HashMap::new(),
            unjudged: Vec::new(),
        })
    }

    /// Also look at these remote branches, as they were before a fetch: one that the fetch has
    /// pruned can still be a parent. Call it before anything is asked.
    pub fn remember(&mut self, earlier: &[RemoteBranch]) {
        for branch in earlier {
            let known = self
                .remote_branches
                .iter()
                .any(|b| b.remote == branch.remote && b.name == branch.name);
            if known {
                continue;
            }
            if !self.groups.contains_key(&branch.name) {
                self.pruned.insert(branch.name.clone());
            }
            let group = self.groups.entry(branch.name.clone()).or_default();
            group.remotes.push(branch.clone());
            self.remote_branches.push(branch.clone());
        }
    }

    /// The bases of `revision`: a branch, a remote branch or any commit, as git reads it. `HEAD`
    /// is the current branch. `explicit` are bases that the caller knows, such as the target of a
    /// merge request; the config of the branch wins over them.
    ///
    /// # Errors
    ///
    /// When `revision` names no commit, and when the history of R cannot be read.
    pub fn find(&mut self, revision: &str, explicit: &[&str]) -> Result<Found> {
        self.unjudged.clear();
        let subject = self.subject(revision)?;
        let branch = subject.local_name().map(str::to_string);
        // Rule 1: a protected branch has no base.
        let answer = if subject
            .name
            .as_deref()
            .is_some_and(|name| self.branches.is_protected(name))
        {
            Answer::Protected
        } else {
            Answer::Bases(self.graph(&subject, explicit)?)
        };
        let mut unjudged = std::mem::take(&mut self.unjudged);
        // A branch that could not be read could be a base.
        unjudged.extend(self.branches.skipped.iter().cloned());
        unjudged.sort_by(|one, other| one.name.cmp(&other.name));
        unjudged.dedup_by(|one, other| one.name == other.name);
        Ok(Found {
            branch,
            tip: subject.tip,
            answer,
            unjudged,
        })
    }

    /// The name of the base `refname` for a script that gives it to git: the short one, unless
    /// git would read that as another ref, such as a tag of that name, or as an option.
    #[must_use]
    pub fn written_name<'name>(&self, refname: &'name str) -> &'name str {
        crate::refs::written_name(self.repo.history(), refname)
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
        self.groups.get(name)
    }

    /// Whether work lands on a branch of this name.
    fn is_target(&self, name: &str) -> bool {
        self.branches.targets.iter().any(|t| t.name == name)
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

fn groups(branches: &Branches, remote: &[RemoteBranch]) -> BTreeMap<String, Group> {
    let mut groups = BTreeMap::<String, Group>::new();
    for branch in &branches.local {
        groups.entry(branch.name.clone()).or_default().local = Some(branch.tip);
    }
    for branch in remote {
        let group = groups.entry(branch.name.clone()).or_default();
        group.remotes.push(branch.clone());
    }
    groups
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

fn candidate(refname: &str, fork: Option<Oid>) -> Candidate {
    Candidate {
        name: short_name(refname).to_string(),
        refname: refname.to_string(),
        fork,
    }
}
