use crate::domain::{BRANCH_UNBORN, GitState};
use crate::error::{Result, WorkpotError};
use git2::{
    ErrorCode, IndexEntryExtendedFlag, IndexEntryFlag, Repository, RepositoryState, Status,
    StatusOptions,
};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Clear hook-injected `GIT_*` so a subprocess uses its `-C`/cwd repo, not the parent checkout.
///
/// A git hook sets `GIT_DIR` / `GIT_WORK_TREE` on the test process; without scrubbing,
/// `git -C {path} fetch` can succeed against the wrong repo and leave remotes empty.
pub fn scrub_git_env(cmd: &mut Command) {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
    ] {
        cmd.env_remove(key);
    }
}

fn program_is_git(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name == "git" || name.eq_ignore_ascii_case("git.exe"))
}

/// Scrub hook `GIT_*` and, for `git`, allow bare repos under `safe.bareRepository=explicit`.
///
/// Newer git may set `safe.bareRepository=explicit`, which rejects even `git -C <bare> …`
/// unless `--git-dir` is used. Workpot routinely targets bare repos; `-c safe.bareRepository=all`
/// keeps fetch/convert/sync working. Git takes no lock that it can do without.
pub fn prepare_git_command(cmd: &mut Command, program: &str) {
    scrub_git_env(cmd);
    if program_is_git(program) {
        cmd.args(["-c", "safe.bareRepository=all"]);
        // `git status` would otherwise lock the index to refresh it, and make a commit that the
        // user runs at the same time fail.
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
}

/// Canonical absolute path to the shared git directory (D-05).
pub fn resolve_git_common_dir(path: &Path) -> Result<PathBuf> {
    // Canonicalize first (T-03-01: path traversal mitigation)
    let canonical = path
        .canonicalize()
        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;

    let repo = Repository::open(&canonical)
        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;

    let common = repo.commondir();

    // commondir() may return a relative path — join to canonical if needed
    let resolved = if common.is_absolute() {
        common.to_path_buf()
    } else {
        canonical.join(common)
    };

    std::fs::canonicalize(&resolved).map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))
}

/// Linked worktrees of a repository plus a count of entries that could not be read.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorktreeListing {
    /// Canonical checkout paths of the readable linked worktrees.
    pub paths: Vec<PathBuf>,
    /// Entries skipped (non-UTF-8 name, unresolvable worktree, missing checkout directory).
    /// Callers making destructive decisions must treat a non-zero value as "unknown".
    pub unreadable: u32,
}

/// Linked worktrees for a repository, reporting entries that could not be read instead of
/// silently dropping them. Every skipped entry is logged at `warn`.
pub fn list_worktrees(repo_path: &Path) -> Result<WorktreeListing> {
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;

    let names = repo
        .worktrees()
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;

    let mut listing = WorktreeListing::default();
    for item in names.iter() {
        // iter yields Result<Option<&str>, Error>; errors and None (non-UTF8) are unreadable
        let name = match item {
            Ok(Some(name)) => name,
            Ok(None) => {
                log::warn!(
                    "skip linked worktree of {}: non-UTF-8 name",
                    repo_path.display()
                );
                listing.unreadable += 1;
                continue;
            }
            Err(e) => {
                log::warn!(
                    "skip linked worktree of {}: cannot read name: {e}",
                    repo_path.display()
                );
                listing.unreadable += 1;
                continue;
            }
        };
        let wt = match repo.find_worktree(name) {
            Ok(wt) => wt,
            Err(e) => {
                log::warn!(
                    "skip linked worktree {name} of {}: {e}",
                    repo_path.display()
                );
                listing.unreadable += 1;
                continue;
            }
        };
        let wt_path = wt.path();
        match std::fs::canonicalize(wt_path) {
            Ok(canon) => listing.paths.push(canon),
            Err(e) => {
                log::warn!("skip worktree {}: {e}", wt_path.display());
                listing.unreadable += 1;
            }
        }
    }

    Ok(listing)
}

/// Linked worktree paths for a bare repository (D-04). Omits the bare worktree entry itself.
/// Unreadable entries are logged and skipped; use [`list_worktrees`] when they matter.
pub fn list_worktree_paths(repo_path: &Path) -> Result<Vec<PathBuf>> {
    list_worktrees(repo_path).map(|listing| listing.paths)
}

/// Open a repository at `path` and query branch, commit, dirty flag, and ahead/behind.
///
/// Changes nothing on disk: libgit2 only saves a refreshed index when it is told to.
///
/// `path` must already be absolute and canonical (see `refresh_git_state`, T-03-01 / T-03-04).
/// All git2 errors map to WorkpotError::GitUnavailable — git2::Error is never exposed.
pub fn open_and_query(path: &Path) -> Result<GitState> {
    debug_assert!(
        path.is_absolute(),
        "open_and_query requires an absolute canonical path"
    );

    let repo = Repository::open(path)
        .map_err(|e| WorkpotError::GitUnavailable(format!("{}: {e}", path.display()).into()))?;

    let head_only = GitState {
        branch: head_name(&repo).ok(),
        head_commit: head_commit(&repo),
        is_dirty: None,
        ahead: None,
        behind: None,
        error: None,
    };
    // D-13: bare repos skip dirty check; return branch if readable, is_dirty=None
    if repo.is_bare() {
        return Ok(head_only);
    }

    let is_dirty = match detect_dirty(&repo) {
        Ok(dirty) => Some(dirty),
        Err(e) => {
            return Ok(GitState {
                error: Some(e.to_string()),
                ..head_only
            });
        }
    };
    let (ahead, behind, error) = match detect_ahead_behind(&repo) {
        Ok((ahead, behind)) => (ahead, behind, None),
        Err(e) => (None, None, Some(e.to_string())),
    };
    Ok(GitState {
        is_dirty,
        ahead,
        behind,
        error,
        ..head_only
    })
}

/// `None` before the first commit, and when HEAD cannot be read; [`head_name`] fails then, too.
fn head_commit(repo: &Repository) -> Option<String> {
    let head = repo.head().ok()?;
    head.target().map(|oid| oid.to_string())
}

/// Branch of a checkout as [`GitState::branch`] has it, without looking at its files.
fn branch_of(checkout: &Path) -> Option<String> {
    head_name(&Repository::open(checkout).ok()?).ok()
}

/// The git directory that belongs to this checkout alone: `.git`, or for a linked worktree its
/// folder in the `worktrees` of the shared one.
pub(crate) fn own_git_dir(checkout: &Path) -> Result<PathBuf> {
    let unavailable = || WorkpotError::GitUnavailable(checkout.to_path_buf());
    let repo = Repository::open(checkout).map_err(|_| unavailable())?;
    repo.path().canonicalize().map_err(|_| unavailable())
}

/// Return the branch name (shorthand) or a 7-char OID for detached HEAD.
/// Returns "unborn" if HEAD points to an unborn branch (empty repo, no commits).
fn head_name(repo: &Repository) -> std::result::Result<String, git2::Error> {
    let head = match repo.head() {
        Ok(h) => h,
        Err(ref e) if e.code() == ErrorCode::UnbornBranch => {
            return Ok(BRANCH_UNBORN.to_string());
        }
        Err(e) => return Err(e),
    };

    if head.is_branch() {
        Ok(head.shorthand().unwrap_or("HEAD").to_string())
    } else {
        // Detached HEAD: store first 7 chars of OID hex (D-01)
        let oid = head
            .target()
            .ok_or_else(|| git2::Error::from_str("no HEAD target"))?;
        let hex = oid.to_string();
        Ok(hex[..7.min(hex.len())].to_string())
    }
}

/// Refuse names that git would read as something else than a branch: options, `+main` (a forced
/// push), `main:other` and `:main` (pushes to, or deletes, another branch), `@` and `HEAD`.
pub(crate) fn check_branch_name(name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(WorkpotError::InvalidInput(
            "branch must not be empty".into(),
        ));
    }
    let is_valid = !name.starts_with('+')
        && name != "@"
        // An error means that the name holds a NUL byte.
        && git2::Branch::name_is_valid(name).unwrap_or(false);
    if is_valid {
        Ok(())
    } else {
        Err(WorkpotError::InvalidInput(format!(
            "not a usable branch name: {name}"
        )))
    }
}

/// Branch that the worktree has checked out; `None` on a detached HEAD. Also a branch without any
/// commit yet.
pub(crate) fn checked_out_branch(worktree: &Path) -> Result<Option<String>> {
    let unavailable = |e: git2::Error| {
        log::warn!("cannot read HEAD of {}: {e}", worktree.display());
        WorkpotError::GitUnavailable(worktree.to_path_buf())
    };
    let repo = Repository::open(worktree).map_err(unavailable)?;
    let head = repo.find_reference("HEAD").map_err(unavailable)?;
    let target = head.symbolic_target().map_err(unavailable)?;
    Ok(target
        .and_then(|name| name.strip_prefix("refs/heads/"))
        .map(str::to_string))
}

/// Return true if the repo has staged or unstaged changes to tracked files.
/// Untracked files, ignored files, and submodule changes are excluded (D-10, D-11, D-12).
pub(crate) fn detect_dirty(repo: &Repository) -> std::result::Result<bool, git2::Error> {
    let mut opts = StatusOptions::new();
    opts.include_untracked(false)
        .recurse_untracked_dirs(false)
        .exclude_submodules(true);

    let statuses = repo.statuses(Some(&mut opts))?;

    let dirty_flags = Status::INDEX_NEW
        | Status::INDEX_MODIFIED
        | Status::INDEX_DELETED
        | Status::INDEX_RENAMED
        | Status::INDEX_TYPECHANGE
        | Status::WT_MODIFIED
        | Status::WT_DELETED
        | Status::WT_RENAMED
        | Status::WT_TYPECHANGE;

    Ok(statuses.iter().any(|e| e.status().intersects(dirty_flags)))
}

/// Why the repo is mid-operation or has unresolved conflicts, or `None` when it is neither.
///
/// Separate from [`detect_dirty`] (shared with the UI dirty indicator): libgit2 reports a
/// conflicted path as `CONFLICTED` only, so an in-progress merge/rebase can look clean there.
pub(crate) fn unfinished_operation_or_conflicts(
    repo: &Repository,
) -> std::result::Result<Option<String>, git2::Error> {
    let state = repo.state();
    if state != RepositoryState::Clean {
        return Ok(Some(format!(
            "repository is in the middle of an operation ({})",
            repository_state_name(state)
        )));
    }
    let mut opts = StatusOptions::new();
    opts.include_untracked(false)
        .recurse_untracked_dirs(false)
        .exclude_submodules(true);
    let statuses = repo.statuses(Some(&mut opts))?;
    if statuses
        .iter()
        .any(|e| e.status().intersects(Status::CONFLICTED))
    {
        return Ok(Some("has conflicted files".into()));
    }
    Ok(None)
}

fn repository_state_name(state: RepositoryState) -> &'static str {
    match state {
        RepositoryState::Clean => "clean",
        RepositoryState::Merge => "merge",
        RepositoryState::Revert | RepositoryState::RevertSequence => "revert",
        RepositoryState::CherryPick | RepositoryState::CherryPickSequence => "cherry-pick",
        RepositoryState::Bisect => "bisect",
        RepositoryState::Rebase
        | RepositoryState::RebaseInteractive
        | RepositoryState::RebaseMerge => "rebase",
        RepositoryState::ApplyMailbox | RepositoryState::ApplyMailboxOrRebase => "apply-mailbox",
    }
}

/// Return true when the repo has untracked (non-ignored) files in the working tree.
pub(crate) fn has_untracked(repo: &Repository) -> std::result::Result<bool, git2::Error> {
    let mut opts = StatusOptions::new();
    opts.include_untracked(true)
        .recurse_untracked_dirs(true)
        .exclude_submodules(true);

    let statuses = repo.statuses(Some(&mut opts))?;
    Ok(statuses
        .iter()
        .any(|e| e.status().intersects(Status::WT_NEW)))
}

/// True when git was told not to look for changes of some tracked file (`git update-index` with
/// `--assume-unchanged` or `--skip-worktree`, or a sparse checkout). [`detect_dirty`] misses them.
pub(crate) fn hides_changes(repo: &Repository) -> std::result::Result<bool, git2::Error> {
    Ok(repo.index()?.iter().any(|entry| {
        IndexEntryFlag::from_bits_truncate(entry.flags).is_valid()
            || IndexEntryExtendedFlag::from_bits_truncate(entry.flags_extended).is_skip_worktree()
    }))
}

/// The first folder in the checkout, at any depth, that is a repo of its own, if any. Git says
/// nothing about one in an ignored folder. Does not follow symbolic links.
pub(crate) fn find_inner_repo(checkout: &Path) -> std::io::Result<Option<PathBuf>> {
    let own_git_dir = checkout.join(".git");
    let mut folders = vec![checkout.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            let path = entry.path();
            if path == own_git_dir {
                continue;
            }
            if entry.file_name() == ".git" {
                return Ok(Some(folder));
            }
            if entry.file_type()?.is_dir() {
                let is_bare_repo = path.join("HEAD").is_file()
                    && path.join("objects").is_dir()
                    && path.join("refs").is_dir();
                if is_bare_repo {
                    return Ok(Some(path));
                }
                folders.push(path);
            }
        }
    }
    Ok(None)
}

/// Return the first path under `repo_path` with untracked files, if any.
pub fn first_untracked_worktree(repo_path: &Path) -> Result<Option<PathBuf>> {
    let paths = if Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?
        .is_bare()
    {
        list_worktree_paths(repo_path)?
    } else {
        vec![
            repo_path
                .canonicalize()
                .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?,
        ]
    };

    for wt_path in paths {
        let repo = Repository::open(&wt_path)
            .map_err(|_| WorkpotError::GitUnavailable(wt_path.clone()))?;
        if has_untracked(&repo).map_err(|_| WorkpotError::GitUnavailable(wt_path.clone()))? {
            return Ok(Some(wt_path));
        }
    }
    Ok(None)
}

/// Return true when HEAD points at a commit rather than a named branch.
pub fn is_detached_head(repo_path: &Path) -> Result<bool> {
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    let head = match repo.head() {
        Ok(h) => h,
        Err(ref e) if e.code() == ErrorCode::UnbornBranch => return Ok(false),
        Err(_) => return Err(WorkpotError::GitUnavailable(repo_path.to_path_buf())),
    };
    Ok(!head.is_branch())
}

/// Oids of every remote-tracking ref tip (`refs/remotes/*`), peeled to commits.
fn remote_tip_oids(repo: &Repository) -> std::result::Result<Vec<git2::Oid>, git2::Error> {
    let mut tips = Vec::new();
    for reference in repo.references_glob("refs/remotes/*")? {
        let reference = reference?;
        // Symbolic refs (e.g. `origin/HEAD`) resolve to a branch tip already listed.
        if let Some(oid) = reference.resolve()?.target() {
            tips.push(oid);
        }
    }
    Ok(tips)
}

/// True when `oid` is reachable from (or equal to) any of the `tips`.
fn reachable_from_any(
    repo: &Repository,
    oid: git2::Oid,
    tips: &[git2::Oid],
) -> std::result::Result<bool, git2::Error> {
    for tip in tips {
        if *tip == oid || repo.graph_descendant_of(*tip, oid)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// True when HEAD is detached at a commit that no remote-tracking ref contains.
pub fn has_unpushed_detached_head(repo_path: &Path) -> Result<bool> {
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    let git_err = |_: git2::Error| WorkpotError::GitUnavailable(repo_path.to_path_buf());
    let head = match repo.head() {
        Ok(h) => h,
        Err(ref e) if e.code() == ErrorCode::UnbornBranch => return Ok(false),
        Err(e) => return Err(git_err(e)),
    };
    if head.is_branch() {
        return Ok(false);
    }
    let oid = head.peel_to_commit().map_err(git_err)?.id();
    let tips = remote_tip_oids(&repo).map_err(git_err)?;
    Ok(!reachable_from_any(&repo, oid, &tips).map_err(git_err)?)
}

/// Name of the first local tag whose commit no remote-tracking ref contains, if any.
pub fn find_unpushed_tag(repo_path: &Path) -> Result<Option<String>> {
    find_unpushed(repo_path, |name| name.starts_with(b"refs/tags/"))
}

/// Name of the first local branch whose tip no remote-tracking ref contains, if any. Unlike
/// [`check_all_branches_synced`], this is not misled by a branch that tracks another local one.
pub(crate) fn find_unpushed_branch(repo_path: &Path) -> Result<Option<String>> {
    find_unpushed(repo_path, |name| name.starts_with(b"refs/heads/"))
}

/// Name of the first ref whose commit no remote-tracking ref contains, if any. Leaves out branches,
/// tags and the stash, which have checks of their own. Tools keep work under such refs.
pub(crate) fn find_unpushed_other_ref(repo_path: &Path) -> Result<Option<String>> {
    const CHECKED_ELSEWHERE: [&[u8]; 3] = [b"refs/remotes/", b"refs/heads/", b"refs/tags/"];
    find_unpushed(repo_path, |name| {
        name != b"refs/stash" && !CHECKED_ELSEWHERE.iter().any(|dir| name.starts_with(dir))
    })
}

fn find_unpushed(repo_path: &Path, is_meant: impl Fn(&[u8]) -> bool) -> Result<Option<String>> {
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    let git_err = |_: git2::Error| WorkpotError::GitUnavailable(repo_path.to_path_buf());
    let tips = remote_tip_oids(&repo).map_err(git_err)?;
    for reference in repo.references().map_err(git_err)? {
        let reference = reference.map_err(git_err)?;
        if !is_meant(reference.name_bytes()) {
            continue;
        }
        let name = reference.shorthand().unwrap_or("<non-UTF-8>").to_string();
        let commit = match reference.peel_to_commit() {
            Ok(commit) => commit,
            // libgit2 reports a tag of a tree/blob as `InvalidSpec` (direct) or `Peel` (via an
            // annotated tag); such tags carry no history to lose.
            Err(e)
                if e.class() == git2::ErrorClass::Object
                    && matches!(e.code(), ErrorCode::InvalidSpec | ErrorCode::Peel) =>
            {
                log::debug!("{name} does not point at a commit: {e}; skipping");
                continue;
            }
            Err(e) => {
                log::warn!("cannot resolve {name} in {}: {e}", repo_path.display());
                return Err(git_err(e));
            }
        };
        if !reachable_from_any(&repo, commit.id(), &tips).map_err(git_err)? {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// Conservative submodule check: `.gitmodules` present or a non-empty `.git/modules`.
pub fn has_submodules(repo_path: &Path) -> Result<bool> {
    if repo_path.join(".gitmodules").exists() {
        return Ok(true);
    }
    let modules = repo_path.join(".git").join("modules");
    match std::fs::read_dir(&modules) {
        Ok(mut entries) => Ok(entries.next().is_some()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Return (ahead, behind) counts relative to the configured upstream branch.
/// Returns (None, None) if HEAD is detached or no upstream is configured (D-04).
fn detect_ahead_behind(
    repo: &Repository,
) -> std::result::Result<(Option<i64>, Option<i64>), git2::Error> {
    let head = match repo.head() {
        Ok(h) => h,
        Err(ref e) if e.code() == ErrorCode::UnbornBranch => {
            return Ok((None, None));
        }
        Err(e) => return Err(e),
    };
    if !head.is_branch() {
        return Ok((None, None)); // detached HEAD has no upstream
    }

    let branch_name = head.shorthand().unwrap_or("");
    let branch = repo.find_branch(branch_name, git2::BranchType::Local)?;
    branch_ahead_behind(repo, &branch)
}

/// Return (ahead, behind) counts of a local branch relative to its upstream.
/// Returns (None, None) if no upstream is configured (D-04).
pub(crate) fn branch_ahead_behind(
    repo: &Repository,
    branch: &git2::Branch<'_>,
) -> std::result::Result<(Option<i64>, Option<i64>), git2::Error> {
    let upstream = match branch.upstream() {
        Ok(u) => u,
        Err(_) => return Ok((None, None)), // no upstream configured (D-04)
    };

    let local_oid = branch
        .get()
        .target()
        .ok_or_else(|| git2::Error::from_str("no local OID"))?;
    let upstream_oid = upstream
        .get()
        .target()
        .ok_or_else(|| git2::Error::from_str("no upstream OID"))?;

    let (ahead, behind) = repo.graph_ahead_behind(local_oid, upstream_oid)?;
    Ok((
        Some(i64::try_from(ahead).unwrap_or(i64::MAX)),
        Some(i64::try_from(behind).unwrap_or(i64::MAX)),
    ))
}

/// Branch sync issues discovered during conversion preflight.
#[derive(Debug, PartialEq, Eq)]
pub enum SyncBlocker {
    NoUpstream { branch: String },
    UnpushedCommits { branch: String, count: usize },
    NonUtf8BranchName,
}

/// Return true when the repository has any stash entries.
pub fn has_stash(repo_path: &Path) -> Result<bool> {
    let mut repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    let mut found = false;
    repo.stash_foreach(|_i, _msg, _oid| {
        found = true;
        false
    })
    .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    Ok(found)
}

/// Check every local branch has an upstream with zero commits ahead.
pub fn check_all_branches_synced(repo_path: &Path) -> Result<Option<SyncBlocker>> {
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;

    let branches = repo
        .branches(Some(git2::BranchType::Local))
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;

    for item in branches {
        let (branch, _) =
            item.map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
        let name = match branch.name() {
            Ok(Some(n)) => n.to_string(),
            Ok(None) => return Ok(Some(SyncBlocker::NonUtf8BranchName)),
            Err(_) => return Ok(Some(SyncBlocker::NonUtf8BranchName)),
        };

        let upstream = match branch.upstream() {
            Ok(u) => u,
            Err(_) => {
                return Ok(Some(SyncBlocker::NoUpstream { branch: name }));
            }
        };

        let local_oid = branch
            .get()
            .target()
            .ok_or_else(|| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
        let upstream_oid = upstream
            .get()
            .target()
            .ok_or_else(|| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;

        let (ahead, _behind) = repo
            .graph_ahead_behind(local_oid, upstream_oid)
            .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;

        if ahead > 0 {
            return Ok(Some(SyncBlocker::UnpushedCommits {
                branch: name,
                count: ahead,
            }));
        }
    }

    Ok(None)
}

fn detect_default_branch(repo: &Repository) -> std::result::Result<String, git2::Error> {
    if let Ok(head_ref) = repo.head()
        && let Ok(name) = head_ref.shorthand()
    {
        return Ok(name.to_string());
    }

    let branches = repo.branches(Some(git2::BranchType::Local))?;
    let mut names: Vec<String> = Vec::new();
    for item in branches {
        let (branch, _) = item?;
        if let Ok(Some(name)) = branch.name() {
            names.push(name.to_string());
        }
    }
    names.sort();
    names
        .into_iter()
        .next()
        .ok_or_else(|| git2::Error::from_str("no branches found"))
}

/// Snapshot of a git remote's fetch and push URLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteConfig {
    pub name: String,
    pub url: String,
    pub push_url: Option<String>,
}

/// Standard multi-branch fetch refspec for a remote (`heads/*` → `remotes/<name>/*`).
pub fn standard_fetch_refspec(remote_name: &str) -> String {
    format!("+refs/heads/*:refs/remotes/{remote_name}/*")
}

fn remote_has_multi_branch_fetch(refspecs: &[String], remote_name: &str) -> bool {
    let needle = format!("refs/heads/*:refs/remotes/{remote_name}/*");
    refspecs.iter().any(|spec| spec.contains(&needle))
}

fn read_fetch_refspecs(repo: &Repository, remote_name: &str) -> Result<Vec<String>> {
    let remote = repo
        .find_remote(remote_name)
        .map_err(|_| WorkpotError::GitUnavailable(repo.path().to_path_buf()))?;
    let specs = remote
        .fetch_refspecs()
        .map_err(|_| WorkpotError::GitUnavailable(repo.path().to_path_buf()))?;
    let mut out = Vec::new();
    for i in 0..specs.len() {
        if let Ok(Some(spec)) = specs.get(i) {
            out.push(spec.to_string());
        }
    }
    Ok(out)
}

/// Ensure `remote.<name>.fetch` maps all heads to `refs/remotes/<name>/*`.
///
/// Returns `true` when the config was rewritten (missing, empty, or single-branch only).
pub fn ensure_remote_fetch_refspec(repo: &Repository, remote_name: &str) -> Result<bool> {
    let current = read_fetch_refspecs(repo, remote_name)?;
    if remote_has_multi_branch_fetch(&current, remote_name) {
        return Ok(false);
    }

    let expected = standard_fetch_refspec(remote_name);
    let mut config = repo
        .config()
        .map_err(|_| WorkpotError::GitUnavailable(repo.path().to_path_buf()))?;
    let key = format!("remote.{remote_name}.fetch");
    while let Ok(()) = config.remove_multivar(&key, ".*") {}
    config
        .set_str(&key, &expected)
        .map_err(|_| WorkpotError::GitUnavailable(repo.path().to_path_buf()))?;
    Ok(true)
}

/// Verify and repair fetch refspecs for every remote in the repo at `path`.
///
/// Soft for callers that log: returns `Ok(repaired_count)` or `Err` only when the
/// repository cannot be opened / remotes cannot be enumerated.
pub fn ensure_repo_fetch_refspecs(path: &Path) -> Result<usize> {
    let repo =
        Repository::open(path).map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
    let names = repo
        .remotes()
        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
    let mut repaired = 0usize;
    for i in 0..names.len() {
        let Ok(Some(name)) = names.get(i) else {
            continue;
        };
        if ensure_remote_fetch_refspec(&repo, name)? {
            log::warn!(
                "repaired missing multi-branch fetch refspec for remote '{name}' in {}",
                path.display()
            );
            repaired += 1;
        }
    }
    Ok(repaired)
}

/// Kind of branch ref for catalog persistence (`branches.kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BranchKind {
    Local,
    Remote,
}

impl BranchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }

    /// Parse `branches.kind` column values (`local` / `remote`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "local" => Some(Self::Local),
            "remote" => Some(Self::Remote),
            _ => None,
        }
    }
}

/// A local or remote branch tip suitable for the `branches` catalog table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BranchRef {
    pub name: String,
    pub kind: BranchKind,
    /// Full OID hex, when the tip resolves.
    pub tip_oid: Option<String>,
    /// Remote name for remote-tracking branches; empty string for locals.
    pub remote_name: String,
}

/// Enumerate local and remote-tracking branches via git2 (Wave 3 catalog persist / Wave 4 read path).
///
/// Remote names are split as `remote_name/branch` (skips `*/HEAD`). Does not consult the DB.
pub fn list_branch_refs(path: &Path) -> Result<Vec<BranchRef>> {
    let repo =
        Repository::open(path).map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;

    let mut out = Vec::new();

    let locals = repo
        .branches(Some(git2::BranchType::Local))
        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
    for item in locals {
        let (branch, _) = item.map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
        let Some(name) = branch
            .name()
            .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?
        else {
            continue;
        };
        out.push(BranchRef {
            name: name.to_string(),
            kind: BranchKind::Local,
            tip_oid: branch.get().target().map(|oid| oid.to_string()),
            remote_name: String::new(),
        });
    }

    let remotes = repo
        .branches(Some(git2::BranchType::Remote))
        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
    for item in remotes {
        let (branch, _) = item.map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
        let Some(full_name) = branch
            .name()
            .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?
        else {
            continue;
        };
        if full_name.ends_with("/HEAD") {
            continue;
        }
        let Some((remote_name, short)) = full_name.split_once('/') else {
            continue;
        };
        if short.is_empty() {
            continue;
        }
        out.push(BranchRef {
            name: short.to_string(),
            kind: BranchKind::Remote,
            tip_oid: branch.get().target().map(|oid| oid.to_string()),
            remote_name: remote_name.to_string(),
        });
    }

    Ok(out)
}

/// Path of a checkout, and its branch when that can be read.
pub type WorktreeHead = (PathBuf, Option<String>);

/// Every linked worktree with its branch.
pub(crate) fn linked_worktree_heads(repo_path: &Path) -> Result<Vec<WorktreeHead>> {
    let paths = list_worktree_paths(repo_path)?;
    Ok(paths
        .into_iter()
        .map(|path| {
            let branch = branch_of(&path);
            (path, branch)
        })
        .collect())
}

/// Worktree checkout paths to persist for a catalog location.
///
/// Non-bare: the location itself plus any linked worktrees.
/// Bare: linked worktrees only (omits the bare store path).
pub fn list_worktree_rows(location_path: &Path) -> Result<Vec<WorktreeHead>> {
    worktree_rows(location_path, linked_worktree_heads(location_path)?)
}

/// As [`list_worktree_rows`], with the linked worktrees that one of the checkouts has listed: all
/// of them list the same.
pub(crate) fn worktree_rows(
    location_path: &Path,
    linked: Vec<WorktreeHead>,
) -> Result<Vec<WorktreeHead>> {
    let unavailable = || WorkpotError::GitUnavailable(location_path.to_path_buf());
    let repo = Repository::open(location_path).map_err(|_| unavailable())?;
    if repo.is_bare() {
        return Ok(linked);
    }
    let itself = location_path.canonicalize().map_err(|_| unavailable())?;
    let mut rows = vec![(itself.clone(), branch_of(&itself))];
    rows.extend(linked.into_iter().filter(|(path, _)| *path != itself));
    Ok(rows)
}

/// List configured remotes for a repository.
pub fn list_remotes(path: &Path) -> Result<Vec<RemoteConfig>> {
    let repo =
        Repository::open(path).map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;

    let names = repo
        .remotes()
        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;

    let mut remotes = Vec::new();
    for i in 0..names.len() {
        let Ok(Some(name)) = names.get(i) else {
            continue;
        };
        let remote = repo
            .find_remote(name)
            .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
        let url = remote
            .url()
            .map(String::from)
            .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
        let push_url = remote.pushurl().ok().flatten().map(String::from);
        remotes.push(RemoteConfig {
            name: name.to_string(),
            url,
            push_url,
        });
    }
    Ok(remotes)
}

/// Sync target remotes to match `remotes` exactly (add/update/delete as needed).
pub fn apply_remotes(path: &Path, remotes: &[RemoteConfig]) -> Result<()> {
    let repo =
        Repository::open(path).map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;

    let current_names: Vec<String> = {
        let names = repo
            .remotes()
            .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
        (0..names.len())
            .filter_map(|i| names.get(i).ok().flatten().map(String::from))
            .collect()
    };

    let snapshot_names: std::collections::HashSet<&str> =
        remotes.iter().map(|r| r.name.as_str()).collect();

    for name in &current_names {
        if !snapshot_names.contains(name.as_str()) {
            repo.remote_delete(name)
                .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
        }
    }

    for remote_cfg in remotes {
        let current_push_url = repo
            .find_remote(&remote_cfg.name)
            .ok()
            .and_then(|remote| remote.pushurl().ok().flatten().map(String::from));

        if current_names.contains(&remote_cfg.name) {
            repo.remote_set_url(&remote_cfg.name, &remote_cfg.url)
                .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
            match (&remote_cfg.push_url, &current_push_url) {
                (Some(url), _) => {
                    repo.remote_set_pushurl(&remote_cfg.name, Some(url))
                        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
                }
                (None, Some(_)) => {
                    repo.remote_set_pushurl(&remote_cfg.name, None)
                        .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
                }
                (None, None) => {}
            }
        } else {
            repo.remote(&remote_cfg.name, &remote_cfg.url)
                .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
            if let Some(push_url) = &remote_cfg.push_url {
                repo.remote_set_pushurl(&remote_cfg.name, Some(push_url))
                    .map_err(|_| WorkpotError::GitUnavailable(path.to_path_buf()))?;
            }
        }
        ensure_remote_fetch_refspec(&repo, &remote_cfg.name)?;
    }

    Ok(())
}

/// Default branch for bare→normal conversion (HEAD symbolic target, else first local branch).
pub(crate) fn detect_default_branch_for_path(repo_path: &Path) -> Result<String> {
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    detect_default_branch(&repo).map_err(|_| {
        WorkpotError::InvalidPath("no branches found — cannot determine default branch".into())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Repository;

    #[test]
    fn open_and_query_bare_repo_skips_dirty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init_bare(&path).expect("init bare");
        let state = open_and_query(&path).expect("query");
        assert_eq!(state.is_dirty, None);
    }

    #[test]
    fn open_and_query_unborn_branch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init(&path).expect("init");
        let state = open_and_query(&path).expect("query");
        assert_eq!(state.branch.as_deref(), Some(crate::domain::BRANCH_UNBORN));
        assert_eq!(state.is_dirty, Some(false));
    }

    #[test]
    fn open_and_query_non_git_directory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        let err = open_and_query(&path).unwrap_err();
        assert!(matches!(err, WorkpotError::GitUnavailable(_)));
    }

    #[test]
    fn open_and_query_reports_branch_and_clean_after_commit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        let repo = Repository::init(&path).expect("init");
        std::fs::write(path.join("README"), "hello").expect("write");
        let mut index = repo.index().expect("index");
        index.add_path(std::path::Path::new("README")).expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("tree");
        let sig = git2::Signature::now("test", "test@example.com").expect("sig");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");

        let state = open_and_query(&path).expect("query");
        assert!(state.branch.is_some(), "branch should be set after commit");
        assert_eq!(state.is_dirty, Some(false));
        assert!(state.error.is_none());
    }

    #[test]
    fn open_and_query_detects_dirty_worktree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        let repo = Repository::init(&path).expect("init");
        std::fs::write(path.join("README"), "hello").expect("write");
        let mut index = repo.index().expect("index");
        index.add_path(std::path::Path::new("README")).expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("tree");
        let sig = git2::Signature::now("test", "test@example.com").expect("sig");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");

        std::fs::write(path.join("README"), "dirty").expect("dirty");

        let state = open_and_query(&path).expect("query");
        assert_eq!(state.is_dirty, Some(true));
    }

    #[test]
    fn list_remotes_round_trip_via_apply_remotes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init(&path).expect("init");
        let repo = Repository::open(&path).expect("open");
        repo.remote("origin", "https://example.com/foo.git")
            .expect("add origin");

        let snapshot = list_remotes(&path).expect("list");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].name, "origin");
        assert_eq!(snapshot[0].url, "https://example.com/foo.git");

        repo.remote_set_url("origin", "https://example.com/bar.git")
            .expect("mutate url");

        apply_remotes(&path, &snapshot).expect("apply");
        let restored = list_remotes(&path).expect("list again");
        assert_eq!(restored, snapshot);
    }

    #[test]
    fn apply_remotes_empty_removes_clone_injected_origin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let source = dir.path().join("source");
        let clone_path = dir.path().join("clone");
        Repository::init(&source).expect("init source");
        let sig = git2::Signature::now("test", "test@example.com").expect("sig");
        std::fs::write(source.join("README"), "hi").expect("write");
        let repo = Repository::open(&source).expect("open source");
        let mut index = repo.index().expect("index");
        index.add_path(std::path::Path::new("README")).expect("add");
        index.write().expect("write");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("tree");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");

        let status = crate::testing::git_cmd()
            .args([
                "clone",
                "-q",
                source.to_str().expect("utf8"),
                clone_path.to_str().expect("utf8"),
            ])
            .status()
            .expect("clone");
        assert!(status.success());

        assert!(!list_remotes(&clone_path).expect("list").is_empty());
        apply_remotes(&clone_path, &[]).expect("clear remotes");
        assert!(list_remotes(&clone_path).expect("list after").is_empty());
    }

    #[test]
    fn resolve_git_common_dir_returns_absolute_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init(&path).expect("init");
        let common = resolve_git_common_dir(&path).expect("common dir");
        assert!(
            common.is_absolute(),
            "common dir must be absolute: {common:?}"
        );
        assert!(common.ends_with(".git"), "expected .git dir: {common:?}");
    }

    #[test]
    fn standard_fetch_refspec_uses_remote_name() {
        assert_eq!(
            standard_fetch_refspec("upstream"),
            "+refs/heads/*:refs/remotes/upstream/*"
        );
    }

    #[test]
    fn ensure_remote_fetch_refspec_repairs_missing_and_is_idempotent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init_bare(&path).expect("init bare");
        let repo = Repository::open(&path).expect("open");
        // Mimic bare clone: URL only, no fetch refspec
        {
            let mut config = repo.config().expect("config");
            config
                .set_str("remote.origin.url", "https://example.com/foo.git")
                .expect("set url");
        }

        let repaired = ensure_remote_fetch_refspec(&repo, "origin").expect("ensure");
        assert!(repaired);
        let specs = read_fetch_refspecs(&repo, "origin").expect("read");
        assert_eq!(specs, vec![standard_fetch_refspec("origin")]);

        let again = ensure_remote_fetch_refspec(&repo, "origin").expect("ensure again");
        assert!(!again);
    }

    #[test]
    fn ensure_remote_fetch_refspec_rewrites_single_branch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init(&path).expect("init");
        let repo = Repository::open(&path).expect("open");
        repo.remote("origin", "https://example.com/foo.git")
            .expect("remote");
        {
            let mut config = repo.config().expect("config");
            let key = "remote.origin.fetch";
            while let Ok(()) = config.remove_multivar(key, ".*") {}
            config
                .set_str(key, "+refs/heads/main:refs/remotes/origin/main")
                .expect("single-branch");
        }

        let repaired = ensure_remote_fetch_refspec(&repo, "origin").expect("ensure");
        assert!(repaired);
        let specs = read_fetch_refspecs(&repo, "origin").expect("read");
        assert_eq!(specs, vec![standard_fetch_refspec("origin")]);
    }

    #[test]
    fn apply_remotes_sets_multi_branch_fetch_refspec() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init_bare(&path).expect("init bare");
        {
            let repo = Repository::open(&path).expect("open");
            let mut config = repo.config().expect("config");
            config
                .set_str("remote.origin.url", "https://example.com/old.git")
                .expect("url");
        }

        apply_remotes(
            &path,
            &[RemoteConfig {
                name: "origin".into(),
                url: "https://example.com/foo.git".into(),
                push_url: None,
            }],
        )
        .expect("apply");

        let repo = Repository::open(&path).expect("open");
        let specs = read_fetch_refspecs(&repo, "origin").expect("read");
        assert_eq!(specs, vec![standard_fetch_refspec("origin")]);
    }

    #[test]
    fn list_branch_refs_local_and_remote() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        let repo = Repository::init(&path).expect("init");
        std::fs::write(path.join("README"), "hello").expect("write");
        let mut index = repo.index().expect("index");
        index.add_path(std::path::Path::new("README")).expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("tree");
        let sig = git2::Signature::now("test", "test@example.com").expect("sig");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");
        repo.remote("origin", "https://example.com/foo.git")
            .expect("remote");
        // Create a remote-tracking ref without fetch.
        let head = repo.head().expect("head").target().expect("oid");
        repo.reference("refs/remotes/origin/main", head, true, "test")
            .expect("remote ref");

        let refs = list_branch_refs(&path).expect("list");
        assert!(
            refs.iter()
                .any(|b| b.kind == BranchKind::Local && !b.name.is_empty()),
            "expected local branch: {refs:?}"
        );
        assert!(
            refs.iter().any(|b| {
                b.kind == BranchKind::Remote && b.remote_name == "origin" && b.name == "main"
            }),
            "expected origin/main: {refs:?}"
        );
    }

    #[test]
    fn list_worktree_rows_includes_non_bare_checkout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init(&path).expect("init");
        let rows = list_worktree_rows(&path).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, path);
    }

    #[test]
    fn apply_remotes_repairs_single_branch_on_update() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().canonicalize().expect("canonicalize");
        Repository::init(&path).expect("init");
        let repo = Repository::open(&path).expect("open");
        repo.remote("origin", "https://example.com/old.git")
            .expect("remote");
        {
            let mut config = repo.config().expect("config");
            let key = "remote.origin.fetch";
            while let Ok(()) = config.remove_multivar(key, ".*") {}
            config
                .set_str(key, "+refs/heads/main:refs/remotes/origin/main")
                .expect("single-branch");
        }

        apply_remotes(
            &path,
            &[RemoteConfig {
                name: "origin".into(),
                url: "https://example.com/new.git".into(),
                push_url: None,
            }],
        )
        .expect("apply");

        let repo = Repository::open(&path).expect("open");
        let specs = read_fetch_refspecs(&repo, "origin").expect("read");
        assert_eq!(specs, vec![standard_fetch_refspec("origin")]);
        let remote = repo.find_remote("origin").expect("find");
        assert_eq!(remote.url().expect("url"), "https://example.com/new.git");
    }
}
