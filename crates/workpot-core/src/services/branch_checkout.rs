//! Switch a worktree to another branch without losing work.
//!
//! What could be lost is checked first, for a clear answer. Git then does the switch, not
//! forced: it checks each file again right before it writes that file.

use crate::error::{Result, WorkpotError};
use crate::infra::git::{self, unfinished_operation_or_conflicts};
use crate::infra::unattended;
use git2::{BranchType, Commit, ObjectType, Repository};
use std::path::Path;

/// Where the branch to switch to comes from.
enum Target<'repo> {
    Local(Commit<'repo>),
    /// Becomes a new local branch that tracks the one on `origin`.
    Origin(Commit<'repo>),
}

impl<'repo> Target<'repo> {
    fn commit(&self) -> &Commit<'repo> {
        match self {
            Self::Local(commit) | Self::Origin(commit) => commit,
        }
    }
}

/// Switch the worktree at `repo_path` to `branch`. No-op when already checked out.
///
/// Refused while there are uncommitted changes to tracked files, in the middle of a merge or
/// rebase, with commits on a detached HEAD that no branch has, and when a file that git does not
/// track is in the way. Submodules stay as they are.
///
/// Take the [`RepoTurn`](crate::RepoTurn) of the repo first.
pub fn checkout_repo_branch(repo_path: &Path, branch: &str) -> Result<()> {
    let branch = branch.trim();
    git::check_branch_name(branch)?;
    let repo = Repository::open(repo_path)
        .map_err(|_| WorkpotError::GitUnavailable(repo_path.to_path_buf()))?;
    if is_on_branch(&repo, branch) {
        return Ok(());
    }
    let target = find_target(&repo, branch)?;
    if let Some(reason) = find_work_at_risk(&repo, repo_path, target.commit())? {
        return Err(refused(repo_path, &reason));
    }
    switch(&repo, repo_path, branch, &target)
}

fn refused(repo_path: &Path, reason: &str) -> WorkpotError {
    WorkpotError::SwitchRefused(format!("{}: {reason}", repo_path.display()))
}

fn is_on_branch(repo: &Repository, branch: &str) -> bool {
    repo.head()
        .is_ok_and(|head| head.is_branch() && head.shorthand().ok() == Some(branch))
}

fn find_target<'repo>(repo: &'repo Repository, branch: &str) -> Result<Target<'repo>> {
    let commit_of = |found: git2::Branch<'repo>| {
        found
            .into_reference()
            .peel_to_commit()
            .map_err(|e| WorkpotError::InvalidInput(format!("cannot read branch {branch}: {e}")))
    };
    if let Ok(local) = repo.find_branch(branch, BranchType::Local) {
        return commit_of(local).map(Target::Local);
    }
    let on_origin = format!("origin/{branch}");
    let remote = repo
        .find_branch(&on_origin, BranchType::Remote)
        .map_err(|_| {
            WorkpotError::InvalidInput(format!(
                "branch {branch} not found, neither here nor as {on_origin}"
            ))
        })?;
    commit_of(remote).map(Target::Origin)
}

/// What a switch to `target` could lose, in words for the user.
fn find_work_at_risk(
    repo: &Repository,
    worktree: &Path,
    target: &Commit<'_>,
) -> Result<Option<String>> {
    let unreadable = |e: git2::Error| refused(worktree, &format!("cannot tell what is safe: {e}"));
    if let Some(operation) = unfinished_operation_or_conflicts(repo).map_err(unreadable)? {
        return Ok(Some(operation));
    }
    if has_uncommitted_changes(worktree)? {
        return Ok(Some(
            "there are uncommitted changes to tracked files; commit or stash them first".into(),
        ));
    }
    if has_commits_on_no_branch(repo).map_err(unreadable)? {
        return Ok(Some(
            "HEAD is detached and has commits that are on no branch; keep them with \
             `git branch <name>` first"
                .into(),
        ));
    }
    let submodule = find_submodule_in_the_way(repo, worktree, target).map_err(unreadable)?;
    Ok(submodule.map(|path| format!("the other branch has a file in place of submodule {path}")))
}

/// Staged or not. Git itself answers, because only it knows the filters of the repo, such as LFS.
///
/// A submodule counts only once its new commit is staged: a switch leaves submodules alone, so they
/// are often behind afterwards.
fn has_uncommitted_changes(worktree: &Path) -> Result<bool> {
    let files = ["status", "--porcelain", "--untracked-files=no"];
    let staged = ["diff", "--cached", "--name-only", "--no-ext-diff"];
    Ok(
        prints_something(worktree, &files, "--ignore-submodules=all")?
            || prints_something(worktree, &staged, "--ignore-submodules=none")?,
    )
}

fn prints_something(worktree: &Path, query: &[&str], submodules: &str) -> Result<bool> {
    let output = unattended::git_in(worktree)
        .arg("--no-optional-locks")
        .args(query)
        .arg(submodules)
        .output()?;
    if output.status.success() {
        Ok(!output.stdout.is_empty())
    } else {
        let reason = unattended::printable(&String::from_utf8_lossy(&output.stderr));
        Err(refused(worktree, &reason))
    }
}

/// Whether HEAD is detached at commits that no branch and no tag leads to.
fn has_commits_on_no_branch(repo: &Repository) -> std::result::Result<bool, git2::Error> {
    if !repo.head_detached()? {
        return Ok(false);
    }
    let mut commits = repo.revwalk()?;
    commits.push_head()?;
    for refs in ["refs/heads/*", "refs/remotes/*", "refs/tags/*"] {
        commits.hide_glob(refs)?;
    }
    commits.next().transpose().map(|commit| commit.is_some())
}

/// Git replaces the folder of a submodule by a file without a look at the work inside.
fn find_submodule_in_the_way(
    repo: &Repository,
    worktree: &Path,
    target: &Commit<'_>,
) -> std::result::Result<Option<String>, git2::Error> {
    const SUBMODULE_MODE: u32 = 0o160_000;
    let tree = target.tree()?;
    let index = repo.index()?;
    let in_the_way = index
        .iter()
        .filter(|entry| entry.mode == SUBMODULE_MODE)
        .map(|entry| String::from_utf8_lossy(&entry.path).into_owned())
        .find(|path| !is_missing_or_empty(&worktree.join(path)) && has_file_on(&tree, path));
    Ok(in_the_way)
}

fn is_missing_or_empty(folder: &Path) -> bool {
    match std::fs::read_dir(folder) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Whether `tree` has a file at `path` or at one of its parents.
fn has_file_on(tree: &git2::Tree<'_>, path: &str) -> bool {
    Path::new(path).ancestors().any(|part| {
        tree.get_path(part)
            .is_ok_and(|entry| entry.kind() == Some(ObjectType::Blob))
    })
}

fn switch(repo: &Repository, worktree: &Path, branch: &str, target: &Target<'_>) -> Result<()> {
    let mut git = unattended::git_in(worktree);
    // Git would overwrite ignored files, such as `.env`, without asking.
    git.args(["switch", "--no-overwrite-ignore", "--no-recurse-submodules"]);
    match target {
        Target::Local(_) => git.args(["--no-guess", branch]),
        // Creates the branch only once the files are in place.
        Target::Origin(_) => git
            .args(["--track", "--create", branch])
            .arg(format!("refs/remotes/origin/{branch}")),
    };
    let finished = unattended::run(git)?;
    if finished.status.success() {
        return Ok(());
    }
    if is_on_branch(repo, branch) {
        // Its status is the one of the `post-checkout` hook, which runs after the switch.
        log::warn!(
            "the hook after switching {} to {branch} failed: {}",
            worktree.display(),
            finished.printed
        );
        return Ok(());
    }
    Err(refused(worktree, &finished.printed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Signature;

    fn init_repo_with_commit(path: &Path) {
        let repo = Repository::init(path).expect("init");
        let sig = Signature::now("test", "test@example.com").expect("sig");
        let tree_id = repo.index().expect("index").write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");
    }

    #[test]
    fn checkout_rejects_empty_branch() {
        let dir = tempfile::tempdir().expect("tempdir");
        init_repo_with_commit(dir.path());
        let err = checkout_repo_branch(dir.path(), "   ").expect_err("empty branch");
        match err {
            WorkpotError::InvalidInput(msg) => assert!(msg.contains("empty")),
            other => panic!("expected InvalidInput, got: {other:?}"),
        }
    }

    #[test]
    fn checkout_rejects_missing_remote_branch() {
        let dir = tempfile::tempdir().expect("tempdir");
        init_repo_with_commit(dir.path());
        let err = checkout_repo_branch(dir.path(), "nonexistent").expect_err("missing remote");
        match err {
            WorkpotError::InvalidInput(msg) => {
                assert!(msg.contains("origin/nonexistent"));
            }
            other => panic!("expected InvalidInput, got: {other:?}"),
        }
    }

    #[test]
    fn checkout_local_branch_is_noop_when_already_checked_out() {
        let dir = tempfile::tempdir().expect("tempdir");
        init_repo_with_commit(dir.path());
        let repo = Repository::open(dir.path()).expect("open");
        let branch = repo
            .head()
            .expect("head")
            .shorthand()
            .expect("branch")
            .to_string();
        checkout_repo_branch(dir.path(), &branch).expect("noop checkout");
    }

    #[test]
    fn checkout_remote_only_creates_tracking_branch() {
        let dir = tempfile::tempdir().expect("tempdir");
        let origin = dir.path().join("origin");
        let work = dir.path().join("work");
        std::fs::create_dir_all(&origin).expect("mkdir origin");
        std::fs::create_dir_all(&work).expect("mkdir work");

        init_repo_with_commit(&origin);
        let origin_repo = Repository::open(&origin).expect("open origin");
        let sig = Signature::now("test", "test@example.com").expect("sig");
        let tree_id = origin_repo
            .index()
            .expect("index")
            .write_tree()
            .expect("tree");
        let tree = origin_repo.find_tree(tree_id).expect("tree");
        origin_repo
            .commit(
                Some("refs/heads/feature"),
                &sig,
                &sig,
                "feature",
                &tree,
                &[],
            )
            .expect("feature commit");

        let work_repo = Repository::init(&work).expect("init work");
        work_repo
            .remote("origin", origin.to_str().expect("utf8 path"))
            .expect("remote");
        let mut remote = work_repo.find_remote("origin").expect("find remote");
        remote
            .fetch(&["refs/heads/*:refs/remotes/origin/*"], None, None)
            .expect("fetch");

        checkout_repo_branch(&work, "feature").expect("checkout remote");

        let head = work_repo.head().expect("head");
        assert_eq!(head.shorthand().ok(), Some("feature"));
        let local = work_repo
            .find_branch("feature", BranchType::Local)
            .expect("local branch");
        assert!(local.upstream().is_ok());
    }
}
