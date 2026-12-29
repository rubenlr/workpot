//! The worktrees of a repository, as `git worktree list` prints them, and the temporary ones of
//! `git catchup --all`.
//!
//! Temporary worktrees are in `workpot-git-catchup-worktrees` of the common git directory, which
//! only its owner can read. Each run has a folder of its own there, with a lock that it holds
//! until it ends and that the system drops when it dies. Only what is in that folder is ever
//! removed, and a link there, or in place of the whole, is not followed.
//!
//! `<worktree>.busy` beside a worktree says that git may have left it half done. Git writes what
//! it prints to that file, so it, and all that it starts, holds it locked as long as it runs,
//! also after its `catchup` was killed. `<worktree>.keep` says that the worktree holds something
//! that must not be lost.
//!
//! A worktree that a run has left stays when it has changes or untracked files, or is not on a
//! branch: somebody can have worked there since. Files that git ignores do not count, and are
//! removed with it. A folder that git never registered as a worktree is removed only when it holds
//! nothing but the `.git` file that git writes first.

use crate::repo::{Repo, stdout_of};
use crate::unattended::{forbid_questions, git_in, prepare_git_command, printable_line};
use crate::{Error, Oid, Result};
use std::fs::{DirBuilder, File, Permissions, TryLockError};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// What `git worktree list` says of one worktree.
#[derive(Debug, Default)]
pub(crate) struct Worktree {
    pub(crate) path: PathBuf,
    pub(crate) head: Option<Oid>,
    /// The full name. `None` for a detached `HEAD`, also during a rebase or a bisect.
    pub(crate) branch: Option<String>,
    pub(crate) bare: bool,
    pub(crate) prunable: bool,
    /// By `git worktree lock`: whoever did it wants it left alone.
    pub(crate) locked: bool,
}

pub(crate) fn list(repo: &Repo) -> Result<Vec<Worktree>> {
    let printed = repo.read(&["worktree", "list", "--porcelain", "-z"])?;
    Ok(parse(&printed))
}

/// `git worktree list --porcelain -z`: each line ends with NUL, and an empty one ends a worktree.
fn parse(printed: &[u8]) -> Vec<Worktree> {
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
            "locked" => worktree.locked = true,
            _ => {}
        }
    }
    worktrees
}

/// The folder of the temporary worktrees, in the common git directory.
const TEMPORARY: &str = "workpot-git-catchup-worktrees";

/// Of a run, and of the folder that all runs share.
const LOCK: &str = "lock";

/// What the folder of a run starts with, and that of a worktree in it.
const RUN: &str = "run-";
const WORKTREE: &str = "catchup-";

const BUSY: &str = "busy";
const KEEP: &str = "keep";

/// What is known of a worktree that is a temporary one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Temporary {
    /// Its run is still going, or that cannot be told.
    InUse,
    /// Its run has died, and git that it started still works there.
    AtWork,
    /// Its run has died, and nothing in it is lost by removing it.
    Abandoned,
    /// Its run has died or given it up, and it holds something.
    Kept,
}

fn root(repo: &Repo) -> Result<PathBuf> {
    Ok(std::fs::canonicalize(repo.history().commondir())?.join(TEMPORARY))
}

/// The folder of the run whose temporary worktree `path` is.
fn run_of(root: &Path, path: &Path) -> Option<PathBuf> {
    let inside = path.strip_prefix(root).ok()?;
    let mut parts = inside.components();
    let run = parts.next()?;
    parts.next()?;
    Some(root.join(run))
}

fn marker(worktree: &Path, kind: &str) -> PathBuf {
    let mut name = worktree.as_os_str().to_os_string();
    name.push(".");
    name.push(kind);
    PathBuf::from(name)
}

fn lock_file(folder: &Path) -> std::io::Result<File> {
    File::options()
        .create(true)
        .append(true)
        .open(folder.join(LOCK))
}

/// The lock of a run that has died; `None` while it holds it, and where that cannot be told.
fn dead(run: &Path) -> Option<File> {
    let lock = lock_file(run).ok()?;
    match lock.try_lock() {
        Ok(()) => Some(lock),
        Err(TryLockError::WouldBlock) => None,
        Err(TryLockError::Error(e)) => {
            log::warn!("cannot lock {}: {e}", run.display());
            None
        }
    }
}

/// Whether git, or a hook, still has the busy marker open as its output.
fn at_work(marker: &Path) -> bool {
    File::open(marker).is_ok_and(|file| matches!(file.try_lock(), Err(TryLockError::WouldBlock)))
}

/// Whether git still works in any worktree of a run.
fn run_at_work(run: &Path) -> bool {
    std::fs::read_dir(run).is_ok_and(|entries| {
        entries
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.path())
            .any(|path| path.extension().is_some_and(|end| end == BUSY) && at_work(&path))
    })
}

/// Whether a worktree of a run that has ended can go without a loss.
fn can_go(worktree: &Path) -> bool {
    if marker(worktree, KEEP).exists() {
        return false;
    }
    // Also where git was stopped in the middle: the user can have worked there since.
    !worktree.exists() || clean(worktree)
}

/// Whether a folder that git never registered holds nothing but what git writes before it has:
/// nothing, or the `.git` file. `false` where that cannot be told.
fn remnant(folder: &Path) -> bool {
    std::fs::read_dir(folder).is_ok_and(|entries| {
        entries.into_iter().all(|entry| {
            entry.is_ok_and(|entry| {
                entry.file_name() == ".git" && entry.file_type().is_ok_and(|kind| kind.is_file())
            })
        })
    })
}

/// On a branch, so that no commit is only here, and with nothing that is not committed.
fn clean(worktree: &Path) -> bool {
    let on_branch = stdout_of(git_in(worktree).args(["symbolic-ref", "-q", "HEAD"]));
    // Named: `status.showUntrackedFiles=no` would hide files that the removal deletes.
    let status = stdout_of(git_in(worktree).args([
        "status",
        "--porcelain",
        "--untracked-files=normal",
        "--ignore-submodules=none",
    ]));
    on_branch.is_ok() && status.is_ok_and(|changes| changes.is_empty())
}

/// What the worktree at `path` is, when it is a temporary one.
pub(crate) fn temporary(repo: &Repo, path: &Path) -> Result<Option<Temporary>> {
    let Some(run) = run_of(&root(repo)?, path) else {
        return Ok(None);
    };
    Ok(Some(if run.exists() && dead(&run).is_none() {
        Temporary::InUse
    } else if at_work(&marker(path, BUSY)) {
        Temporary::AtWork
    } else if can_go(path) {
        Temporary::Abandoned
    } else {
        Temporary::Kept
    }))
}

/// `git worktree <args> <path>`.
fn worktree_command(repo: &Repo, at_terminal: bool) -> Result<Command> {
    let mut command = Command::new("git");
    prepare_git_command(&mut command, "git");
    if !at_terminal {
        forbid_questions(&mut command);
    }
    let top = repo.work_tree().ok_or(Error::NoWorkTree)?;
    command
        .arg("-C")
        .arg(top)
        .arg("--git-dir")
        .arg(std::fs::canonicalize(repo.history().commondir())?)
        .args(["-c", "submodule.recurse=false", "worktree"]);
    Ok(command)
}

/// Remove a temporary worktree with all that is in it, and only one of those.
fn remove(repo: &Repo, path: &Path) -> Result<()> {
    if run_of(&root(repo)?, path).is_none() {
        return Err(Error::Git("that is no temporary worktree".to_string()));
    }
    let mut command = worktree_command(repo, false)?;
    // Twice `--force`: also one that git locked while it made it.
    command
        .args(["remove", "--force", "--force", "--"])
        .arg(path);
    stdout_of(&mut command)?;
    for kind in [BUSY, KEEP] {
        remove_marker(&marker(path, kind));
    }
    Ok(())
}

fn remove_marker(marker: &Path) {
    if let Err(e) = std::fs::remove_file(marker)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("cannot remove {}: {e}", marker.display());
    }
}

/// Remove the folder of a run, unless a worktree in it has to stay. Of what else is there, only
/// the files that a run writes are removed.
fn remove_run(run: &Path) {
    if let Err(e) = try_remove_run(run) {
        log::warn!("cannot remove {}: {e}", run.display());
    }
}

fn try_remove_run(run: &Path) -> std::io::Result<()> {
    let (mut half_made, mut files) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(run)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        // Of the entry itself: a link to a folder is not one.
        if entry.file_type()?.is_dir() {
            // A folder that git never finished to make is still marked as busy.
            if !name.starts_with(WORKTREE) || !marker(&path, BUSY).exists() || !remnant(&path) {
                return Ok(());
            }
            half_made.push(path);
        } else if name == LOCK || path.extension().is_some_and(|e| e == BUSY || e == KEEP) {
            files.push(path);
        }
    }
    for folder in half_made {
        std::fs::remove_dir_all(folder)?;
    }
    for file in files {
        std::fs::remove_file(file)?;
    }
    std::fs::remove_dir(run)
}

/// Whether `path` is a folder itself, and no link to one.
fn is_folder(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|found| found.is_dir())
}

/// The folder that all runs share, made when it is not there, and locked: a run that makes its
/// folder and one that looks for dead ones must not meet.
fn shared(repo: &Repo) -> Result<(PathBuf, File)> {
    let root = root(repo)?;
    // Through a link, what is in somebody's folder would pass for what runs have left.
    if root.symlink_metadata().is_ok() && !is_folder(&root) {
        return Err(Error::Git(format!(
            "{} is a link or a file, not a folder of the temporary worktrees; remove it",
            printable_line(&root.to_string_lossy())
        )));
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&root)?;
    std::fs::set_permissions(&root, Permissions::from_mode(0o700))?;
    let lock = lock_file(&root)?;
    if let Err(e) = lock.lock() {
        log::warn!("cannot lock {}: {e}", root.display());
    }
    Ok((root, lock))
}

/// Remove the temporary worktrees of runs that have died. Gives those that hold something, and
/// stay.
pub(crate) fn remove_left(repo: &Repo) -> Result<Vec<PathBuf>> {
    let mut kept = Vec::new();
    if repo.work_tree().is_none() || !root(repo)?.exists() {
        return Ok(kept);
    }
    let (root, _shared) = shared(repo)?;
    let registered = list(repo)?;
    // Never the one that this run was started in.
    let here = repo.work_tree().map(std::fs::canonicalize).transpose()?;
    for entry in std::fs::read_dir(&root)? {
        let run = entry?.path();
        let of_a_run = run
            .file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with(RUN));
        if !of_a_run || !is_folder(&run) || here.as_ref().is_some_and(|here| here.starts_with(&run))
        {
            continue;
        }
        let Some(_lock) = dead(&run) else {
            continue;
        };
        // Nothing of it is touched while git works there: a later run does.
        if run_at_work(&run) {
            continue;
        }
        let mut stays = false;
        for worktree in &registered {
            if run_of(&root, &worktree.path).as_ref() != Some(&run) {
                continue;
            }
            let removed = can_go(&worktree.path) && {
                let done = remove(repo, &worktree.path);
                if let Err(e) = &done {
                    log::warn!("cannot remove {}: {e}", worktree.path.display());
                }
                done.is_ok()
            };
            if !removed {
                stays = true;
                kept.push(worktree.path.clone());
            }
        }
        // What git never registered, and is more than what it writes first.
        for folder in unregistered(&run, &registered) {
            stays = true;
            kept.push(folder);
        }
        if !stays {
            remove_run(&run);
        }
    }
    Ok(kept)
}

/// The folders of a run that are no worktree and have to stay.
fn unregistered(run: &Path, registered: &[Worktree]) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(run) else {
        return Vec::new();
    };
    entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.path())
        .filter(|path| is_folder(path) && !remnant(path))
        .filter(|path| registered.iter().all(|one| one.path != *path))
        .collect()
}

/// The temporary worktrees of one run.
#[derive(Default)]
pub(crate) struct Temporaries {
    /// Its folder, and the lock that says that it is going.
    run: Option<(PathBuf, File)>,
    made: usize,
}

impl Temporaries {
    /// The folder for the next worktree of this run.
    fn folder(&mut self, repo: &Repo) -> Result<PathBuf> {
        let run = match &self.run {
            Some((run, _)) => run.clone(),
            None => {
                let (root, _shared) = shared(repo)?;
                let run = tempfile::Builder::new()
                    .prefix(RUN)
                    .permissions(Permissions::from_mode(0o700))
                    .tempdir_in(&root)?
                    .keep();
                let lock = lock_file(&run)?;
                if let Err(e) = lock.try_lock() {
                    log::warn!("cannot lock {}: {e}", run.display());
                }
                self.run = Some((run.clone(), lock));
                run
            }
        };
        self.made += 1;
        Ok(run.join(format!("{WORKTREE}{}-{}", std::process::id(), self.made)))
    }

    /// The command that makes a worktree with `branch` checked out, and the folder. It is marked
    /// as busy until [`Checkout::settled`] says that nothing is half done.
    pub(crate) fn add(
        &mut self,
        repo: &Repo,
        branch: &str,
        at_terminal: bool,
    ) -> Result<(Command, Checkout)> {
        let path = self.folder(repo)?;
        let checkout = Checkout { path };
        File::create(checkout.busy())?;
        let mut command = worktree_command(repo, at_terminal)?;
        command
            .args(["add", "--quiet", "--"])
            .arg(&checkout.path)
            .arg(branch);
        Ok((command, checkout))
    }
}

impl Drop for Temporaries {
    fn drop(&mut self) {
        if let Some((run, _lock)) = &self.run {
            remove_run(run);
        }
    }
}

/// One temporary worktree. [`Self::end`] removes it, unless it has to be kept; one that is only
/// dropped stays for the next run to look at.
pub(crate) struct Checkout {
    pub(crate) path: PathBuf,
}

impl Checkout {
    /// The file that git is given as its output while it works here.
    pub(crate) fn busy(&self) -> PathBuf {
        marker(&self.path, BUSY)
    }

    /// Remove a worktree that git made, and that nothing is to be done in.
    pub(crate) fn discard(self, repo: &Repo) -> Option<PathBuf> {
        self.settled();
        match remove(repo, &self.path) {
            Ok(()) => None,
            Err(e) => {
                log::warn!("cannot remove {}: {e}", self.path.display());
                Some(self.path)
            }
        }
    }

    /// What was done in it has ended.
    pub(crate) fn settled(&self) {
        remove_marker(&marker(&self.path, BUSY));
    }

    /// Remove it, unless `whole` says that something in it must not be lost, or it is not on a
    /// branch: commits that only its `HEAD` has would be lost. Gives the folder that stays.
    pub(crate) fn end(self, repo: &Repo, whole: bool) -> Option<PathBuf> {
        let unlisted = list(repo).is_ok_and(|all| all.iter().all(|one| one.path != self.path));
        // Git made none: the folder, marked as busy, goes with that of the run.
        if unlisted {
            return None;
        }
        let attached = stdout_of(git_in(&self.path).args(["symbolic-ref", "-q", "HEAD"])).is_ok();
        if whole && attached {
            match remove(repo, &self.path) {
                Ok(()) => return None,
                Err(e) => log::warn!("cannot remove {}: {e}", self.path.display()),
            }
        }
        if let Err(e) = File::create(marker(&self.path, KEEP)) {
            log::warn!("cannot mark {} as kept: {e}", self.path.display());
        }
        self.settled();
        Some(self.path)
    }
}
