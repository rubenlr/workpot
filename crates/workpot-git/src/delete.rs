//! Deletes finished local branches: the only thing here that removes something of the user. When
//! in doubt, a branch is kept.
//!
//! Only a `merged`, `squashed` or `stacked` branch is deleted, with `git branch -D` of the user.
//! Git itself refuses a branch that a worktree uses, also during a rebase or a bisect.
//!
//! # Branches that are built on a finished one
//!
//! A branch whose commits are all in a target loses nothing by going. A `squashed`, `stacked` or
//! rebased one has commits that no target contains. An **open** branch is **built on** it when it
//! shares any of them, and it is the only place that still says where its own work begins.
//!
//! - Open is every local branch that is not one of the finished ones of the listing, at the commit
//!   that was listed: also a protected one, one that could not be read or checked, and the
//!   detached `HEAD` of a worktree. So several finished branches of one stack do not keep each
//!   other.
//! - It contains the work **as it landed** when it has the commit of the target with which the
//!   work landed. When that commit is not known, because only a simulated merge proved the work,
//!   a merge of the finished branch into what the open one has of the target must change nothing
//!   there.
//!
//! Without both, the finished branch is kept.

use crate::branches::Branches;
use crate::landed::{Checker, Proof};
use crate::leftovers::{Leftover, Listing};
use crate::refs::HEADS;
use crate::repo::{Repo, failure, stdout_of};
use crate::restore::{self, Setting};
use crate::unattended::{printable, printable_line};
use crate::{Error, Oid, Result};
use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::process::Output;

/// What `git config --get-regexp` exits with when no key matches.
const NO_KEY_MATCHES: i32 = 1;

/// Who is built on a finished branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Builder {
    Branch(String),
    /// The path of a worktree.
    DetachedHead(PathBuf),
}

/// Why a branch stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// Its label does not say that it is finished.
    NotFinished,
    /// A worktree has it checked out. A prunable one is gone from disk.
    CheckedOut { at: PathBuf, prunable: bool },
    /// It is what `HEAD` of a bare repository names.
    BareHead,
    /// Open work is built on it and does not have it as it landed in `target`.
    BuiltOn {
        builders: Vec<Builder>,
        target: String,
    },
    /// It is not at the commit that was checked. `None` when it is gone.
    Moved { now: Option<Oid> },
    /// Git did not delete it, and this is what it said, safe to print.
    Refused(String),
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFinished => f.write_str("nothing proves that its work landed"),
            Self::CheckedOut { at, prunable } => {
                let at = printable_line(&at.to_string_lossy());
                if *prunable {
                    write!(
                        f,
                        "it is checked out in {at}, which is gone; run `git worktree prune` first"
                    )
                } else {
                    write!(
                        f,
                        "it is checked out in {at}; switch to another branch there first"
                    )
                }
            }
            Self::BareHead => f.write_str("HEAD of this bare repository names it"),
            Self::BuiltOn { builders, target } => {
                let builders: Vec<String> = builders.iter().map(Builder::shown).collect();
                write!(
                    f,
                    "{} built on its commits and without the work as it landed; merge or rebase onto {} there first",
                    builders.join(", "),
                    printable_line(target)
                )
            }
            Self::Moved { now: Some(now) } => write!(f, "it moved to {now} since it was checked"),
            Self::Moved { now: None } => f.write_str("it is gone already"),
            Self::Refused(said) => f.write_str(said),
        }
    }
}

impl Builder {
    fn shown(&self) -> String {
        match self {
            Self::Branch(name) => format!("the branch {} is", printable_line(name)),
            Self::DetachedHead(at) => format!(
                "the detached HEAD in {} is",
                printable_line(&at.to_string_lossy())
            ),
        }
    }
}

/// A branch that was deleted, and how to get it back.
#[derive(Debug, Clone)]
pub struct Deleted {
    pub name: String,
    /// The commit that it was at.
    pub commit: Oid,
    /// What it was set to follow, such as `origin/feat`.
    pub upstream: Option<String>,
    /// A shell command that restores the branch and its settings.
    pub restore: String,
    /// What the command does not restore.
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Deleted(Deleted),
    Kept(Kept),
}

/// Deletes branches of one listing.
pub struct Deleter<'a> {
    repo: &'a Repo,
    branches: &'a Branches,
    /// Names and tips of the finished branches of the listing.
    finished: HashSet<(String, Oid)>,
}

impl<'a> Deleter<'a> {
    #[must_use]
    pub fn new(repo: &'a Repo, branches: &'a Branches, listing: &Listing) -> Self {
        let finished = listing
            .branches
            .iter()
            .filter(|branch| branch.label.is_finished())
            .map(|branch| (branch.name.clone(), branch.tip))
            .collect();
        Self {
            repo,
            branches,
            finished,
        }
    }

    /// Why the branch must stay, as the repository is now. `None` when it can be deleted.
    ///
    /// # Errors
    ///
    /// When that cannot be found out. The branch must stay then too.
    pub fn kept(&self, branch: &Leftover) -> Result<Option<Kept>> {
        if !branch.label.is_finished() {
            return Ok(Some(Kept::NotFinished));
        }
        let now = self.tip_of(&branch.name)?;
        if now != Some(branch.tip) {
            return Ok(Some(Kept::Moved { now }));
        }
        let worktrees = self.worktrees()?;
        if let Some(kept) = self.in_use(&worktrees, &branch.name)? {
            return Ok(Some(kept));
        }
        match &branch.proof {
            // All its commits are in a target.
            None => Ok(None),
            Some(proof) => self.built_on(&worktrees, branch, proof),
        }
    }

    /// Delete the branch, if it still can be.
    ///
    /// # Errors
    ///
    /// When it cannot be found out whether it can be, or whether git did it.
    pub fn delete(&self, branch: &Leftover) -> Result<Outcome> {
        if let Some(kept) = self.kept(branch)? {
            return Ok(Outcome::Kept(kept));
        }
        let settings = self.settings(&branch.name)?;
        // The last look before git deletes, because `git branch -D` takes no expected commit.
        let now = self.tip_of(&branch.name)?;
        if now != Some(branch.tip) {
            return Ok(Outcome::Kept(Kept::Moved { now }));
        }
        let output = self
            .repo
            .git()
            // The full hash, in words that can be read.
            .args(["-c", "core.abbrev=no", "branch", "-D", "--", &branch.name])
            .env("LC_ALL", "C")
            .output()?;
        // A hook can veto, and git can delete the branch and still fail to clean its settings.
        if self.tip_of(&branch.name)?.is_some() {
            return Ok(Outcome::Kept(Kept::Refused(failure(&output).to_string())));
        }
        let was = deleted_commit(&output).unwrap_or_else(|| {
            log::warn!("git did not say which commit it deleted");
            branch.tip
        });
        if was != branch.tip {
            return self.put_back(&branch.name, was, &settings);
        }
        Ok(Outcome::Deleted(self.deleted(&branch.name, was, &settings)))
    }

    fn deleted(&self, name: &str, commit: Oid, settings: &[Setting]) -> Deleted {
        let git_dir = self.repo.history().commondir();
        let (restore, omitted) = restore::command(git_dir, name, commit, settings);
        let note = (!omitted.is_empty()).then(|| {
            format!(
                "set {} again yourself: it holds a password, so it is not printed",
                printable_line(&omitted.join(", "))
            )
        });
        Deleted {
            name: name.to_string(),
            commit,
            upstream: upstream_in(name, settings),
            restore,
            note,
        }
    }

    /// The branch moved between the last look and the delete: create it where it was then.
    fn put_back(&self, name: &str, was: Oid, settings: &[Setting]) -> Result<Outcome> {
        let refname = format!("{HEADS}{name}");
        let restored = stdout_of(self.repo.git().args([
            "update-ref",
            &refname,
            &was.to_string(),
            // Only when nobody else has created it meanwhile.
            "",
        ]));
        if let Err(e) = restored {
            let lost = self.deleted(name, was, settings);
            return Err(Error::Git(format!(
                "it moved while it was deleted, and could not be restored ({e}); restore it with: {}",
                lost.restore
            )));
        }
        for (position, (key, value)) in settings.iter().enumerate() {
            let first = settings[..position].iter().all(|(other, _)| other != key);
            let how = if first { "--replace-all" } else { "--add" };
            if let Err(e) = stdout_of(self.repo.git().args(["config", how, key, value])) {
                let key = printable_line(key);
                log::warn!("cannot restore the setting {key}: {e}");
            }
        }
        Ok(Outcome::Kept(Kept::Moved { now: Some(was) }))
    }

    fn tip_of(&self, name: &str) -> Result<Option<Oid>> {
        match self.repo.history().refname_to_id(&format!("{HEADS}{name}")) {
            Ok(tip) => Ok(Some(tip)),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn worktrees(&self) -> Result<Vec<Worktree>> {
        let printed = self.repo.read(&["worktree", "list", "--porcelain", "-z"])?;
        Ok(parse_worktrees(&printed))
    }

    /// Whether a worktree has the branch checked out.
    fn in_use(&self, worktrees: &[Worktree], name: &str) -> Result<Option<Kept>> {
        let refname = format!("{HEADS}{name}");
        if let Some(worktree) = worktrees
            .iter()
            .find(|worktree| worktree.branch.as_deref() == Some(&refname))
        {
            return Ok(Some(Kept::CheckedOut {
                at: worktree.path.clone(),
                prunable: worktree.prunable,
            }));
        }
        if !worktrees.iter().any(|worktree| worktree.bare) {
            return Ok(None);
        }
        let bare = git2::Repository::open(self.repo.history().commondir())?;
        let head = bare.find_reference("HEAD")?;
        let named = head.symbolic_target_bytes() == Some(refname.as_bytes());
        Ok(named.then_some(Kept::BareHead))
    }

    /// The open work that shares commits with the branch and does not have its work as it landed.
    fn built_on(
        &self,
        worktrees: &[Worktree],
        branch: &Leftover,
        proof: &Proof,
    ) -> Result<Option<Kept>> {
        let own: HashSet<Oid> = self
            .branches
            .unlanded(self.repo, branch.tip)?
            .into_iter()
            .collect();
        if own.is_empty() {
            return Ok(None);
        }
        let mut open = self.open_branches()?;
        open.extend(worktrees.iter().filter_map(|worktree| {
            let tip = worktree.head.filter(|_| worktree.branch.is_none())?;
            Some((Builder::DetachedHead(worktree.path.clone()), tip))
        }));
        let mut checker = None;
        let mut builders = Vec::new();
        for (builder, tip) in open {
            let unlanded = self.branches.unlanded(self.repo, tip)?;
            if !unlanded.iter().any(|commit| own.contains(commit)) {
                continue;
            }
            let has_it = match proof.commit {
                Some(landed) => self.contains(tip, landed)?,
                None => self.has_the_content(&mut checker, proof, branch.tip, tip)?,
            };
            if !has_it {
                builders.push(builder);
            }
        }
        Ok((!builders.is_empty()).then(|| Kept::BuiltOn {
            builders,
            target: format!("{}/{}", proof.target.remote, proof.target.name),
        }))
    }

    /// Every local branch that is not one of the finished ones.
    fn open_branches(&self) -> Result<Vec<(Builder, Oid)>> {
        let printed = self.repo.read(&[
            "for-each-ref",
            "--format=%(objectname)%00%(symref)%00%(refname)",
            HEADS,
        ])?;
        let mut open = Vec::new();
        for line in printed.split(|byte| *byte == b'\n') {
            let line = String::from_utf8_lossy(line);
            let mut fields = line.split('\0');
            let (Some(tip), Some(symref), Some(refname)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            // Another name for a branch, not a branch.
            if !symref.is_empty() {
                continue;
            }
            let name = refname.strip_prefix(HEADS).unwrap_or(refname).to_string();
            let entry = (name, Oid::from_str(tip)?);
            if !self.finished.contains(&entry) {
                open.push((Builder::Branch(entry.0), entry.1));
            }
        }
        Ok(open)
    }

    fn contains(&self, tip: Oid, commit: Oid) -> Result<bool> {
        Ok(tip == commit || self.repo.history().graph_descendant_of(tip, commit)?)
    }

    /// Whether what `open` has of the target holds all of the work of `finished`.
    fn has_the_content(
        &self,
        checker: &mut Option<Checker<'a>>,
        proof: &Proof,
        finished: Oid,
        open: Oid,
    ) -> Result<bool> {
        let checker = match checker {
            Some(checker) => checker,
            None => checker.insert(Checker::new(self.repo, self.branches)?),
        };
        checker.taken_has_work(proof.target.tip, open, finished)
    }

    /// The settings of the branch in the config of the repository, which `git branch -D` removes.
    fn settings(&self, name: &str) -> Result<Vec<Setting>> {
        let output = self
            .repo
            .git()
            .args(["config", "--local", "--null", "--get-regexp", r"^branch\."])
            .output()?;
        if output.status.code() == Some(NO_KEY_MATCHES) {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            return Err(failure(&output));
        }
        let prefix = format!("branch.{name}.");
        Ok(crate::repo::config_entries(&output.stdout)
            .into_iter()
            // A variable has no dot: `a.b` is another branch than `a`.
            .filter(|(key, _)| {
                key.strip_prefix(&prefix)
                    .is_some_and(|variable| !variable.contains('.'))
            })
            .collect())
    }
}

/// The upstream in the settings of a branch, as `origin/feat`.
fn upstream_in(name: &str, settings: &[Setting]) -> Option<String> {
    let value = |variable: &str| {
        let key = format!("branch.{name}.{variable}");
        settings
            .iter()
            .rev()
            .find(|(found, _)| *found == key)
            .map(|(_, value)| value.as_str())
    };
    let merge = value("merge")?;
    let branch = merge.strip_prefix(HEADS).unwrap_or(merge);
    match value("remote")? {
        "." => Some(branch.to_string()),
        // A URL can stand in place of a name, with a password.
        remote => Some(format!("{}/{branch}", printable(remote))),
    }
}

/// The hash in `Deleted branch feat (was <hash>).`
fn deleted_commit(output: &Output) -> Option<Oid> {
    let printed = String::from_utf8_lossy(&output.stdout);
    let (_, after) = printed.rsplit_once("(was ")?;
    Oid::from_str(after.split_once(')')?.0).ok()
}

/// What `git worktree list` says of one worktree.
#[derive(Debug, Default)]
struct Worktree {
    path: PathBuf,
    head: Option<Oid>,
    /// The full name. `None` for a detached `HEAD`, also during a rebase or a bisect.
    branch: Option<String>,
    bare: bool,
    prunable: bool,
}

/// `git worktree list --porcelain -z`: each line ends with NUL, and an empty one ends a worktree.
fn parse_worktrees(printed: &[u8]) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = Vec::new();
    for line in printed.split(|byte| *byte == 0) {
        let line = String::from_utf8_lossy(line);
        let (key, value) = line.split_once(' ').unwrap_or((&line, ""));
        if key == "worktree" {
            worktrees.push(Worktree {
                path: PathBuf::from(value),
                ..Worktree::default()
            });
            continue;
        }
        let Some(worktree) = worktrees.last_mut() else {
            continue;
        };
        match key {
            // All zeros for a branch without commits.
            "HEAD" => worktree.head = Oid::from_str(value).ok().filter(|head| !head.is_zero()),
            "branch" => worktree.branch = Some(value.to_string()),
            "bare" => worktree.bare = true,
            "prunable" => worktree.prunable = true,
            _ => {}
        }
    }
    worktrees
}
