#![allow(clippy::disallowed_methods)]

mod common;

use common::{git_in, git_out};
use git2::{Repository, Signature};
use std::fs;
use std::path::{Path, PathBuf};
use workpot_core::services::branch_checkout::checkout_repo_branch;
use workpot_core::{AppContext, WorkpotError};

fn init_repo_with_feature_branch(repo_path: &Path) {
    let repo = Repository::init(repo_path).expect("git init");
    let sig = Signature::now("test", "test@example.com").expect("sig");
    let tree_id = repo.index().expect("index").write_tree().expect("tree");
    let tree = repo.find_tree(tree_id).expect("find tree");
    repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
        .expect("commit");
    let tree_id2 = repo.index().expect("index").write_tree().expect("tree");
    let tree2 = repo.find_tree(tree_id2).expect("tree");
    repo.commit(
        Some("refs/heads/feature"),
        &sig,
        &sig,
        "feature",
        &tree2,
        &[],
    )
    .expect("feature commit");
}

fn bare_repo_with_worktree(parent: &Path) -> (PathBuf, PathBuf) {
    let bare_path = parent.join("myproject.git");
    // Path-arg init (not cwd): survives hook-injected GIT_DIR via common::git_cmd scrub.
    let status = common::git_cmd()
        .args(["init", "--bare", "-q", "-b", "main"])
        .arg(&bare_path)
        .status()
        .expect("bare init");
    assert!(status.success(), "bare init failed");
    // Identity is set inside seed_bare_repo's seed worktree; bare needs no config here.
    common::seed_bare_repo(&bare_path);

    let wt_path = parent.join("wt-main");
    let status = common::git_cmd()
        .args(["-C"])
        .arg(&bare_path)
        .args([
            "worktree",
            "add",
            "-q",
            wt_path.to_str().expect("utf8"),
            "main",
        ])
        .status()
        .expect("worktree add");
    assert!(status.success(), "worktree add failed");
    for (key, val) in [("user.email", "t@example.com"), ("user.name", "Test")] {
        let output = common::git_cmd()
            .args(["config", "--local", key, val])
            .current_dir(&wt_path)
            .output()
            .expect("config");
        assert!(
            output.status.success(),
            "git config {key} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let status = common::git_cmd()
        .args(["remote", "add", "origin"])
        .arg(&bare_path)
        .current_dir(&wt_path)
        .status()
        .expect("remote");
    assert!(status.success(), "remote add failed");
    let status = common::git_cmd()
        .args(["push", "-q", "-u", "origin", "main"])
        .current_dir(&wt_path)
        .status()
        .expect("push upstream");
    assert!(status.success(), "push upstream failed");
    (bare_path, wt_path)
}

#[test]
fn checkout_switches_local_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, "watch_roots = []\nexcludes = []\n").expect("config");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let repo_path = dir.path().join("sample");
    init_repo_with_feature_branch(&repo_path);
    ctx.register_manual(&repo_path).expect("register");

    ctx.checkout_repo_branch(&repo_path, "feature")
        .expect("checkout");

    let opened = Repository::open(&repo_path).expect("open");
    let head = opened.head().expect("head");
    assert_eq!(head.shorthand().ok(), Some("feature"));
}

#[test]
fn checkout_resolves_bare_catalog_key() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, "watch_roots = []\nexcludes = []\n").expect("config");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let (bare_path, wt_path) = bare_repo_with_worktree(dir.path());

    let bare_repo = Repository::open(&bare_path).expect("open bare");
    let sig = Signature::now("test", "test@example.com").expect("sig");
    let tree_id = bare_repo
        .index()
        .expect("index")
        .write_tree()
        .expect("tree");
    let tree = bare_repo.find_tree(tree_id).expect("tree");
    bare_repo
        .commit(
            Some("refs/heads/feature"),
            &sig,
            &sig,
            "feature",
            &tree,
            &[],
        )
        .expect("feature commit on bare");

    let work_repo = Repository::open(&wt_path).expect("open worktree");
    let mut remote = work_repo.find_remote("origin").expect("origin");
    remote
        .fetch(&["refs/heads/*:refs/remotes/origin/*"], None, None)
        .expect("fetch feature");

    ctx.register_manual(&bare_path).expect("register bare");

    ctx.checkout_repo_branch(&bare_path, "feature")
        .expect("checkout via bare catalog key");

    let opened = Repository::open(&wt_path).expect("reopen worktree");
    let head = opened.head().expect("head");
    assert_eq!(head.shorthand().ok(), Some("feature"));
}

/// Repo on `main` with the file `a`. Branch `feature` changes it and adds `extra` and `dir/file`.
struct Fixture {
    dir: tempfile::TempDir,
    repo: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = dir.path().join("sample");
        fs::create_dir(&repo).expect("mkdir");
        let fixture = Self { dir, repo };
        fixture.git(&["init", "-q", "-b", "main"]);
        fixture.write("a", "main");
        fixture.write(".gitignore", ".env\n");
        fixture.commit_all("main");
        fixture.git(&["switch", "-q", "-c", "feature"]);
        fixture.write("a", "feature");
        fixture.write("extra", "feature");
        fixture.write("dir/file", "feature");
        fixture.write(".env", "feature");
        fixture.git(&["add", "-f", ".env"]);
        fixture.commit_all("feature");
        fixture.git(&["switch", "-q", "main"]);
        fixture
    }

    fn git(&self, args: &[&str]) {
        git_in(&self.repo, args);
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.repo.join(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.repo.join(file)).expect("read")
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn head(&self) -> String {
        git_out(&self.repo, &["rev-parse", "--abbrev-ref", "HEAD"])
    }

    /// Everything that a switch could change: where HEAD is, the index and the files.
    fn snapshot(&self) -> (String, String, String) {
        (
            self.head(),
            git_out(&self.repo, &["ls-files", "--stage"]),
            git_out(&self.repo, &["status", "--porcelain", "--ignored"]),
        )
    }

    /// Switching to `branch` is refused with a `reason` and changes nothing.
    fn assert_refused(&self, branch: &str, reason: &str) {
        let before = self.snapshot();
        let error = checkout_repo_branch(&self.repo, branch).expect_err("refused");
        match &error {
            WorkpotError::SwitchRefused(message) => {
                assert!(message.contains(reason), "{message}");
                assert!(message.contains(self.repo.to_str().expect("utf8")));
            }
            other => panic!("expected SwitchRefused, got {other:?}"),
        }
        assert_eq!(self.snapshot(), before);
    }
}

#[test]
fn switch_changes_the_files_and_keeps_untracked_ones() {
    let fixture = Fixture::new();
    fixture.write("untracked", "mine");

    checkout_repo_branch(&fixture.repo, " feature ").expect("switch");

    assert_eq!(fixture.head(), "feature");
    assert_eq!(fixture.read("a"), "feature");
    assert_eq!(fixture.read("untracked"), "mine");
}

#[test]
fn uncommitted_changes_are_never_carried_over_or_lost() {
    let unstaged = Fixture::new();
    unstaged.write("a", "mine");
    unstaged.assert_refused("feature", "uncommitted changes to tracked files");
    assert_eq!(unstaged.read("a"), "mine");

    let staged = Fixture::new();
    staged.write("new", "mine");
    staged.git(&["add", "new"]);
    staged.assert_refused("feature", "uncommitted changes to tracked files");
    assert_eq!(staged.read("new"), "mine");

    let deleted = Fixture::new();
    fs::remove_file(deleted.repo.join("a")).expect("rm");
    deleted.assert_refused("feature", "uncommitted changes to tracked files");
}

#[test]
fn changes_that_the_status_hides_survive_as_well() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let fixture = Fixture::new();
        fixture.git(&["update-index", flag, "a"]);
        // Of another length: git cannot tell a change of the same second and size.
        fixture.write("a", "mine, longer");
        fixture.assert_refused("feature", "would be overwritten");
        assert_eq!(fixture.read("a"), "mine, longer");
    }
}

#[test]
fn files_that_git_does_not_track_are_not_overwritten() {
    for file in ["extra", ".env", "extra/inside", "dir"] {
        let fixture = Fixture::new();
        fixture.write(file, "mine");
        let top = file.split('/').next().expect("name");
        fixture.assert_refused("feature", top);
        assert_eq!(fixture.read(file), "mine");
    }
}

#[test]
fn failed_switch_to_a_remote_branch_creates_no_local_one() {
    let fixture = Fixture::new();
    fixture.git(&["update-ref", "refs/remotes/origin/feature", "feature"]);
    fixture.git(&["branch", "-q", "-D", "feature"]);
    let origin = fixture.dir.path().join("origin");
    fixture.git(&["remote", "add", "origin", origin.to_str().expect("utf8")]);
    fixture.write("extra", "mine");

    fixture.assert_refused("feature", "extra");
    assert_eq!(git_out(&fixture.repo, &["branch", "--list", "feature"]), "");

    fs::remove_file(fixture.repo.join("extra")).expect("rm");
    checkout_repo_branch(&fixture.repo, "feature").expect("switch");
    let upstream = ["rev-parse", "--abbrev-ref", "feature@{upstream}"];
    assert_eq!(git_out(&fixture.repo, &upstream), "origin/feature");
}

#[test]
fn unfinished_merge_and_rebase_stay_as_they_are() {
    let conflict = |start: &[&str]| {
        let fixture = Fixture::new();
        fixture.write("a", "other");
        fixture.commit_all("conflicting");
        let args = [
            &["-c", "user.name=T", "-c", "user.email=t@example.com"],
            start,
        ]
        .concat();
        let output = common::git_cmd()
            .args(args)
            .current_dir(&fixture.repo)
            .output()
            .expect("git");
        assert!(!output.status.success(), "{start:?} should conflict");
        fixture
    };
    conflict(&["merge", "feature"]).assert_refused("feature", "merge");
    conflict(&["rebase", "feature"]).assert_refused("main", "rebase");

    // Nothing to commit any more, but the merge has not ended.
    let resolved = conflict(&["merge", "feature"]);
    resolved.git(&["checkout", "-q", "HEAD", "--", "."]);
    resolved.git(&["rm", "-rfq", "--ignore-unmatch", "extra", "dir", ".env"]);
    resolved.assert_refused("feature", "merge");
}

#[test]
fn commits_on_no_branch_are_not_left_behind() {
    let fixture = Fixture::new();
    fixture.git(&["switch", "-q", "--detach"]);
    checkout_repo_branch(&fixture.repo, "feature").expect("nothing to lose yet");

    fixture.git(&["switch", "-q", "--detach"]);
    fixture.write("a", "mine");
    fixture.commit_all("on no branch");
    fixture.assert_refused("main", "on no branch");

    fixture.git(&["tag", "keep"]);
    checkout_repo_branch(&fixture.repo, "main").expect("the tag keeps the commit");
}

#[test]
fn branch_of_another_worktree_is_refused() {
    let fixture = Fixture::new();
    fixture.git(&["worktree", "add", "-q", "../linked", "feature"]);
    fixture.assert_refused("feature", "linked");
}

#[test]
fn work_in_a_submodule_survives() {
    let fixture = Fixture::new();
    let library = fixture.dir.path().join("library");
    fs::create_dir(&library).expect("mkdir");
    git_in(&library, &["init", "-q", "-b", "main"]);
    git_in(&library, &["commit", "-q", "--allow-empty", "-m", "init"]);
    fixture.git(&["switch", "-q", "-c", "with-file"]);
    fixture.write("sub", "a file");
    fixture.commit_all("a file");
    fixture.git(&["switch", "-q", "-c", "with-submodule", "main"]);
    fixture.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "--quiet",
        "add",
        "../library",
        "sub",
    ]);
    fixture.commit_all("a submodule");
    fixture.write("sub/work", "mine");

    fixture.assert_refused("with-file", "submodule sub");
    assert_eq!(fixture.read("sub/work"), "mine");

    checkout_repo_branch(&fixture.repo, "main").expect("a submodule does not block");
    assert_eq!(fixture.read("sub/work"), "mine");
    checkout_repo_branch(&fixture.repo, "with-submodule").expect("back");
    assert_eq!(fixture.read("sub/work"), "mine");

    git_in(
        &fixture.repo.join("sub"),
        &["commit", "-q", "--allow-empty", "-m", "newer"],
    );
    fixture.git(&["switch", "-q", "-c", "same", "with-submodule"]);
    checkout_repo_branch(&fixture.repo, "with-submodule").expect("not staged");
    fixture.git(&["add", "sub"]);
    fixture.assert_refused("same", "uncommitted changes");
}

#[test]
fn names_with_a_meaning_for_git_are_no_branches() {
    let fixture = Fixture::new();
    fixture.git(&["switch", "-q", "feature"]);
    fixture.git(&["switch", "-q", "main"]);
    for name in [
        "-",
        "--detach",
        "-f",
        "@{-1}",
        "@",
        "HEAD",
        "HEAD~1",
        "+feature",
        "feature:main",
        "a b",
        "refs/heads/feature",
        "main..feature",
    ] {
        let error = checkout_repo_branch(&fixture.repo, name).expect_err(name);
        assert!(matches!(error, WorkpotError::InvalidInput(_)), "{error:?}");
        assert_eq!(fixture.head(), "main", "{name}");
    }

    let odd = "it's;$(touch${IFS}x)";
    fixture.git(&["branch", odd, "feature"]);
    checkout_repo_branch(&fixture.repo, odd).expect("switch");
    assert_eq!(fixture.head(), odd);
}

#[test]
fn hook_after_the_switch_does_not_undo_it() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    let hook = fixture.repo.join(".git/hooks/post-checkout");
    fs::create_dir_all(hook.parent().expect("parent")).expect("mkdir");
    fs::write(&hook, "#!/bin/sh\nexit 3\n").expect("hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");

    checkout_repo_branch(&fixture.repo, "feature").expect("switched");

    assert_eq!(fixture.head(), "feature");
}

#[test]
fn catalog_shows_the_new_branch_at_once() {
    let fixture = Fixture::new();
    fixture.git(&["update-ref", "refs/remotes/origin/feature", "feature"]);
    fixture.git(&["branch", "-q", "-D", "feature"]);
    fixture.git(&["remote", "add", "origin", "../origin"]);
    let config = fixture.dir.path().join("config.toml");
    let ctx =
        AppContext::open_with_paths(config, fixture.dir.path().join("workpot.db")).expect("open");
    let path = ctx.register_manual(&fixture.repo).expect("register").path;

    let folder = ctx.checkout_repo_branch(&path, "feature").expect("switch");

    assert_eq!(folder, path);
    assert_eq!(
        ctx.list_repos().expect("list")[0].branch.as_deref(),
        Some("feature")
    );
    let branches = ctx.list_location_branches(path.to_str().expect("utf8"));
    let local = branches
        .expect("branches")
        .into_iter()
        .filter(|branch| branch.kind.as_str() == "local")
        .map(|branch| branch.name)
        .collect::<Vec<_>>();
    assert_eq!(local, ["feature", "main"]);
}
