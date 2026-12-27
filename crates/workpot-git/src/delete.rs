//! Deletes finished local branches: the only thing here that removes something of the user. When
//! in doubt, a branch is kept.
//!
//! Only a `merged`, `squashed` or `stacked` branch is deleted, with `git branch -D` of the user.
//! Git itself refuses a branch that a worktree uses, also during a rebase or a bisect.
//!
//! The rule for branches that are built on a finished one is in `built_on`.

mod built_on;
mod kept;
mod worktrees;

pub use kept::{Builder, Kept};

use crate::branches::Branches;
use crate::leftovers::{Leftover, Listing};
use crate::refs::HEADS;
use crate::repo::{Repo, failure, stdout_of};
use crate::restore::{self, Lost, Setting};
use crate::unattended::{printable, printable_line};
use crate::{Error, Oid, Result};
use std::collections::HashSet;
use std::process::Output;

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
        let worktrees = worktrees::list(self.repo)?;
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
        // Git says which commit it deleted only when it did. A hook can veto. Once git has said
        // it, nothing may stand between the user and the restore command.
        let said = deleted_commit(&output);
        if said.is_none() && self.tip_of(&branch.name)?.is_some() {
            return Ok(Outcome::Kept(Kept::Refused(failure(&output).to_string())));
        }
        let name = printable_line(&branch.name);
        // It can delete the branch and still fail to clean its settings.
        if !output.status.success() {
            log::warn!("deleting {name}: {}", failure(&output));
        }
        let was = said.unwrap_or_else(|| {
            log::warn!("git did not say which commit of {name} it deleted");
            branch.tip
        });
        let lost = Lost {
            name: &branch.name,
            tip: was,
            settings: &settings,
        };
        if was != branch.tip {
            return self.put_back(&lost);
        }
        Ok(Outcome::Deleted(self.deleted(&lost)))
    }

    fn deleted(&self, lost: &Lost<'_>) -> Deleted {
        let git_dir = self.repo.history().commondir();
        let (restore, omitted) = restore::command(git_dir, lost);
        let note = (!omitted.is_empty()).then(|| {
            format!(
                "set {} again yourself: it holds a password, so it is not printed",
                printable_line(&omitted.join(", "))
            )
        });
        Deleted {
            name: lost.name.to_string(),
            commit: lost.tip,
            upstream: upstream_in(lost.name, lost.settings),
            restore,
            note,
        }
    }

    /// The branch moved between the last look and the delete: create it where it was then.
    fn put_back(&self, lost: &Lost<'_>) -> Result<Outcome> {
        let refname = format!("{HEADS}{}", lost.name);
        let restored = stdout_of(self.repo.git().args([
            "update-ref",
            &refname,
            &lost.tip.to_string(),
            // Only when nobody else has created it meanwhile.
            "",
        ]));
        if let Err(e) = restored {
            let gone = self.deleted(lost);
            return Err(Error::Git(format!(
                "it moved while it was deleted, and could not be restored ({e}); restore it with: {}",
                gone.restore
            )));
        }
        for (how, key, value) in restore::writes(lost.settings) {
            if let Err(e) = stdout_of(self.repo.git().args(["config", how, key]).arg(value)) {
                let key = printable_line(key);
                log::warn!("cannot restore the setting {key}: {e}");
            }
        }
        Ok(Outcome::Kept(Kept::Moved {
            now: Some(lost.tip),
        }))
    }

    fn tip_of(&self, name: &str) -> Result<Option<Oid>> {
        match self.repo.history().refname_to_id(&format!("{HEADS}{name}")) {
            Ok(tip) => Ok(Some(tip)),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether a worktree has the branch checked out.
    fn in_use(&self, worktrees: &[worktrees::Worktree], name: &str) -> Result<Option<Kept>> {
        let refname = format!("{HEADS}{name}");
        // Where the file system ignores case, `git switch FEAT` puts `refs/heads/FEAT` in `HEAD`
        // for the branch `feat`, and git deletes `feat` then.
        let ignore_case = self.ignores_case()?;
        let names_it = |found: &[u8]| {
            found == refname.as_bytes()
                || (ignore_case
                    && String::from_utf8_lossy(found).to_lowercase() == refname.to_lowercase())
        };
        if let Some(worktree) = worktrees.iter().find(|worktree| {
            worktree
                .branch
                .as_deref()
                .is_some_and(|branch| names_it(branch.as_bytes()))
        }) {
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
        let named = head.symbolic_target_bytes().is_some_and(names_it);
        Ok(named.then_some(Kept::BareHead))
    }

    fn ignores_case(&self) -> Result<bool> {
        match self.repo.history().config()?.get_bool("core.ignorecase") {
            Ok(ignores) => Ok(ignores),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The settings of the branch in the config of the repository, which `git branch -D` removes.
    fn settings(&self, name: &str) -> Result<Vec<Setting>> {
        let prefix = format!("branch.{name}.");
        Ok(self
            .repo
            .local_config(r"^branch\.")?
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
            .map(|(_, value)| value.to_string_lossy())
    };
    let merge = value("merge")?;
    let branch = merge.strip_prefix(HEADS).unwrap_or(&merge);
    match value("remote")?.as_ref() {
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
