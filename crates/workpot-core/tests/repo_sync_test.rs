#![allow(clippy::disallowed_methods)]

mod common;

use common::{git_in, git_out};
use std::fs;
use std::path::PathBuf;
use workpot_core::services::repo_sync::{
    SyncDirection, SyncFailure, SyncedBranch, run_repo_sync, sync_branch,
};
use workpot_core::services::sync_cmd::build_sync_command;
use workpot_core::{AppContext, WorkpotError};

fn init_git_repo(parent: &std::path::Path, name: &str) -> (git2::Repository, PathBuf) {
    let repo_path = parent.join(name);
    let on_main = &mut git2::RepositoryInitOptions::new();
    let repo = git2::Repository::init_opts(&repo_path, on_main.initial_head("main"))
        .expect("git2::Repository::init_opts");
    (repo, repo_path)
}

fn make_commit(repo: &git2::Repository, message: &str) -> git2::Oid {
    let workdir = repo.workdir().expect("workdir");
    let file_path = workdir.join("file.txt");
    fs::write(&file_path, b"hello\n").expect("write");
    let mut index = repo.index().expect("index");
    index
        .add_path(std::path::Path::new("file.txt"))
        .expect("add_path");
    index.write().expect("index write");
    let tree_oid = index.write_tree().expect("write_tree");
    let tree = repo.find_tree(tree_oid).expect("find tree");
    let sig = git2::Signature::now("Test", "t@example.com").expect("sig");
    let parent_commit = match repo.head() {
        Ok(head_ref) => {
            let oid = head_ref.target().expect("target");
            Some(repo.find_commit(oid).expect("parent"))
        }
        Err(_) => None,
    };
    let parents: Vec<&git2::Commit> = parent_commit.iter().collect();
    repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &parents)
        .expect("commit")
}

#[test]
fn build_sync_command_substitutes_path_and_branch() {
    let (program, args) = build_sync_command(
        "git -C {path} pull origin {branch}",
        std::path::Path::new("/tmp/repo"),
        "develop",
    )
    .expect("parse");
    assert_eq!(program, "git");
    assert!(args.contains(&"develop".to_string()));
}

#[test]
fn run_repo_sync_rejects_unindexed_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let err = run_repo_sync(&ctx, "/tmp/not-indexed", "main", SyncDirection::Push)
        .expect_err("not indexed");
    assert!(
        err.summary.to_lowercase().contains("not found"),
        "expected not found, got: {err}"
    );
}

#[test]
fn run_repo_sync_rejects_empty_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let (repo, path) = init_git_repo(dir.path(), "sync-empty-branch");
    make_commit(&repo, "init");
    ctx.register_manual(&path).expect("register");
    let path_str = path.display().to_string();
    let err = run_repo_sync(&ctx, &path_str, "", SyncDirection::Pull).expect_err("empty branch");
    assert!(err.summary.contains("branch"));
}

#[test]
fn run_repo_sync_push_success_refreshes_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        r#"
watch_roots = []
excludes = []
push_cmd = "/usr/bin/true {path} {branch}"
pull_cmd = "/usr/bin/true {path} {branch}"
"#,
    )
    .expect("write config");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let (repo, path) = init_git_repo(dir.path(), "sync-push-ok");
    make_commit(&repo, "init");
    ctx.register_manual(&path).expect("register");
    let path_str = path.canonicalize().expect("canon").display().to_string();
    run_repo_sync(&ctx, &path_str, "main", SyncDirection::Push).expect("push sync");
    let repos = ctx.list_repos().expect("list");
    assert_eq!(repos.len(), 1);
    assert!(
        repos[0].branch.is_some(),
        "branch should be refreshed after push"
    );
    assert!(repos[0].git_refreshed_at.is_some());
}

#[test]
fn run_repo_sync_command_failure_returns_sync_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        r#"
watch_roots = []
excludes = []
push_cmd = "/usr/bin/false {path} {branch}"
pull_cmd = "/usr/bin/true {path} {branch}"
"#,
    )
    .expect("write config");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let (repo, path) = init_git_repo(dir.path(), "sync-fail");
    make_commit(&repo, "init");
    ctx.register_manual(&path).expect("register");
    let path_str = path.canonicalize().expect("canon").display().to_string();
    let err = run_repo_sync(&ctx, &path_str, "main", SyncDirection::Push).expect_err("push fail");
    assert!(
        err.summary.contains("exited with status"),
        "expected exit status summary, got: {}",
        err.summary
    );
    assert!(
        !err.full_detail.is_empty() || err.summary.contains("false"),
        "SyncFailure should carry detail or program name"
    );
}

#[test]
fn run_repo_sync_success_refreshes_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        r#"
watch_roots = []
excludes = []
push_cmd = "/usr/bin/true {path} {branch}"
pull_cmd = "/usr/bin/true {path} {branch}"
"#,
    )
    .expect("write config");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let (repo, path) = init_git_repo(dir.path(), "sync-ok");
    make_commit(&repo, "init");
    ctx.register_manual(&path).expect("register");
    let path_str = path.canonicalize().expect("canon").display().to_string();
    run_repo_sync(&ctx, &path_str, "main", SyncDirection::Pull).expect("sync");
    let repos = ctx.list_repos().expect("list");
    assert_eq!(repos.len(), 1);
    assert!(repos[0].branch.is_some(), "branch should be refreshed");
    assert!(repos[0].git_refreshed_at.is_some());
}

fn failure(printed: &str) -> SyncFailure {
    WorkpotError::GitFailed(printed.to_string()).into()
}

#[test]
fn failure_summary_names_the_git_rejection() {
    let printed = "error: failed to push some refs to 'origin'\nhint: pull first";
    let failure = failure(printed);
    assert_eq!(failure.full_detail, printed);
    assert_eq!(
        failure.summary,
        "error: failed to push some refs to 'origin'"
    );
}

#[test]
fn failure_summary_names_the_hk_step() {
    let printed = "Running pre-push hooks\n✗ cargo-fmt-check\n  cargo fmt --check failed\n";
    assert_eq!(
        failure(printed).summary,
        "pre-push hook failed: cargo-fmt-check"
    );
}

#[test]
fn failure_summary_is_the_last_line_otherwise() {
    let printed = "remote: Permission denied\nfatal: unable to access\n";
    assert_eq!(failure(printed).summary, "fatal: unable to access");
}

#[test]
fn failure_summary_is_short() {
    let summary = failure(&"x".repeat(250)).summary;
    assert_eq!(summary.chars().count(), 201);
    assert!(summary.ends_with('…'));
}

/// The clone `work` of `origin.git`, both with one commit on `main`, in a catalog.
struct Fixture {
    dir: tempfile::TempDir,
    ctx: AppContext,
    work: PathBuf,
}

impl Fixture {
    fn new(config: &str) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("path");
        git_in(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        common::seed_bare_repo(&root.join("origin.git"));
        git_in(&root, &["clone", "-q", "origin.git", "work"]);
        let work = root.join("work");
        // For the merges of a pull, which run without the identity that `git_in` sets.
        git_in(&work, &["config", "user.name", "T"]);
        git_in(&work, &["config", "user.email", "t@example.com"]);
        let config_path = root.join("config.toml");
        fs::write(&config_path, config).expect("config");
        let ctx = AppContext::open_with_paths(config_path, root.join("workpot.db")).expect("open");
        ctx.register_manual(&work).expect("register");
        Self { dir, ctx, work }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().expect("path").join(name)
    }

    fn sync(&self, branch: Option<&str>, direction: SyncDirection) -> Result<SyncedBranch, String> {
        sync_branch(&self.ctx, &self.work, branch, direction).map_err(|e| e.to_string())
    }

    fn pull(&self, branch: Option<&str>) -> Result<SyncedBranch, String> {
        self.sync(branch, SyncDirection::Pull)
    }

    fn push(&self, branch: Option<&str>) -> Result<SyncedBranch, String> {
        self.sync(branch, SyncDirection::Push)
    }

    fn commit(&self, folder: &str, file: &str, text: &str) -> String {
        let folder = self.path(folder);
        fs::write(folder.join(file), text).expect("write");
        git_in(&folder, &["add", file]);
        git_in(&folder, &["commit", "-q", "-m", file]);
        git_out(&folder, &["rev-parse", "HEAD"])
    }

    /// Commit to `branch` on the remote, from another clone.
    fn commit_upstream(&self, branch: &str, file: &str, text: &str) -> String {
        if !self.path("other").exists() {
            let root = self.path("");
            git_in(&root, &["clone", "-q", "origin.git", "other"]);
        }
        git_in(&self.path("other"), &["switch", "-q", "-C", branch]);
        let commit = self.commit("other", file, text);
        git_in(&self.path("other"), &["push", "-q", "origin", branch]);
        commit
    }

    fn tip(&self, folder: &str, branch: &str) -> String {
        let name = format!("refs/heads/{branch}");
        git_out(&self.path(folder), &["rev-parse", &name])
    }

    fn hook(&self, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let hook = self.work.join(".git/hooks").join(name);
        fs::create_dir_all(hook.parent().expect("parent")).expect("mkdir");
        fs::write(&hook, script).expect("hook");
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

#[test]
fn current_branch_is_pushed_and_pulled_by_default() {
    let fixture = Fixture::new("");
    let mine = fixture.commit("work", "mine", "1");
    let pushed = fixture.push(None).expect("push");
    assert_eq!(pushed.branch, "main");
    assert_eq!(pushed.folder, fixture.work);
    assert!(pushed.output.contains("main -> main"), "{}", pushed.output);
    assert_eq!(fixture.tip("origin.git", "main"), mine);

    let theirs = fixture.commit_upstream("main", "theirs", "1");
    let pulled = fixture.pull(None).expect("pull");
    assert_eq!(pulled.branch, "main");
    assert_eq!(fixture.tip("work", "main"), theirs);
}

#[test]
fn any_local_branch_can_be_pushed_and_a_new_one_shows_in_the_output() {
    let fixture = Fixture::new("");
    git_in(&fixture.work, &["branch", "feature"]);

    let pushed = fixture.push(Some("feature")).expect("push");

    assert!(pushed.output.contains("[new branch]"), "{}", pushed.output);
    assert_eq!(
        fixture.tip("origin.git", "feature"),
        fixture.tip("work", "main")
    );
}

#[test]
fn rejected_push_changes_nothing_on_the_remote() {
    let fixture = Fixture::new("");
    let theirs = fixture.commit_upstream("main", "theirs", "1");
    fixture.commit("work", "mine", "1");

    let error = fixture.push(None).expect_err("rejected");

    assert!(error.contains("[rejected]"), "{error}");
    assert_eq!(fixture.tip("origin.git", "main"), theirs);
}

#[test]
fn names_that_would_force_delete_or_redirect_a_push_are_refused() {
    let fixture = Fixture::new("");
    let theirs = fixture.commit_upstream("main", "theirs", "1");
    fixture.commit("work", "mine", "1");
    // Git accepts this as a branch name and `git push origin +main` as a forced push.
    git_in(&fixture.work, &["update-ref", "refs/heads/+main", "HEAD"]);

    for name in [
        "+main",
        ":main",
        "main:other",
        "--force",
        "-f",
        "HEAD",
        "@",
        "",
        "refs/heads/main",
    ] {
        for direction in [SyncDirection::Push, SyncDirection::Pull] {
            let error = sync_branch(&fixture.ctx, &fixture.work, Some(name), direction);
            assert!(
                matches!(error, Err(WorkpotError::InvalidInput(_))),
                "{name}: {error:?}"
            );
        }
    }
    // Nor as the current branch.
    let head = ["symbolic-ref", "HEAD", "refs/heads/+main"];
    git_in(&fixture.work, &head);
    let error = fixture.push(None).expect_err("+main");
    assert!(error.contains("not a usable branch name"), "{error}");
    assert_eq!(fixture.tip("origin.git", "main"), theirs);
}

#[test]
fn pull_never_merges_one_branch_into_another() {
    let fixture = Fixture::new("");
    let theirs = fixture.commit_upstream("feature", "theirs", "1");
    git_in(&fixture.work, &["fetch", "-q"]);
    git_in(&fixture.work, &["branch", "-q", "feature", "origin/main"]);
    let main = fixture.tip("work", "main");

    let error = fixture.pull(Some("feature")).expect_err("not checked out");
    assert!(error.contains("feature is not checked out"), "{error}");
    assert_eq!(fixture.tip("work", "main"), main);

    git_in(
        &fixture.work,
        &["worktree", "add", "-q", "../linked", "feature"],
    );
    let pulled = fixture.pull(Some("feature")).expect("pull in the worktree");
    assert_eq!(pulled.folder, fixture.path("linked"));
    assert_eq!(fixture.tip("work", "feature"), theirs);
    assert_eq!(fixture.tip("work", "main"), main);
}

#[test]
fn pull_of_a_branch_that_has_diverged_fails_without_a_change() {
    let fixture = Fixture::new("");
    git_in(&fixture.work, &["config", "pull.ff", "only"]);
    fixture.commit_upstream("main", "theirs", "1");
    let mine = fixture.commit("work", "mine", "1");

    fixture.pull(None).expect_err("diverged");

    assert_eq!(fixture.tip("work", "main"), mine);
    assert_eq!(git_out(&fixture.work, &["status", "--porcelain"]), "");
}

#[test]
fn catalog_shows_what_a_failed_pull_has_changed() {
    let fixture = Fixture::new("");
    git_in(&fixture.work, &["config", "pull.rebase", "false"]);
    fixture.commit_upstream("main", "file", "theirs");
    fixture.commit("work", "file", "mine");

    let error = fixture.pull(None).expect_err("conflict");

    assert!(error.contains("CONFLICT"), "{error}");
    let record = &fixture.ctx.list_repos().expect("list")[0];
    assert_eq!((record.ahead, record.behind), (Some(1), Some(1)));
}

#[test]
fn nothing_to_pull_or_push_on_a_detached_head() {
    let fixture = Fixture::new("");
    git_in(&fixture.work, &["switch", "-q", "--detach"]);
    for error in [fixture.pull(None), fixture.push(None)] {
        let error = error.expect_err("no branch");
        assert!(error.contains("detached HEAD"), "{error}");
    }
}

#[test]
fn missing_branches_are_named() {
    let fixture = Fixture::new("");
    let error = fixture.push(Some("nope")).expect_err("unknown");
    assert!(error.contains("no local branch nope"), "{error}");

    git_in(&fixture.work, &["switch", "-q", "-c", "only-here"]);
    let error = fixture.pull(None).expect_err("not on the remote");
    assert!(error.contains("only-here"), "{error}");
}

#[test]
fn failing_hook_shows_its_own_message_and_stops_the_push() {
    let fixture = Fixture::new("");
    let before = fixture.tip("origin.git", "main");
    fixture.commit("work", "mine", "1");
    fixture.hook(
        "pre-push",
        "#!/bin/sh\nread -r answer </dev/tty && exit 0\nworkpot-no-such-tool\n",
    );

    let error = fixture.push(None).expect_err("hook");

    assert!(error.contains("workpot-no-such-tool"), "{error}");
    assert_eq!(fixture.tip("origin.git", "main"), before);
}

#[test]
fn commands_are_told_that_nobody_can_answer() {
    let print = "sh -c 'echo prompt=$GIT_TERMINAL_PROMPT askpass=$SSH_ASKPASS_REQUIRE'";
    let config = format!(
        "push_cmd = \"{print} {{path}} {{branch}}\"\npull_cmd = \"{print} {{path}} {{branch}}\"\n"
    );
    let fixture = Fixture::new(&config);

    for direction in [SyncDirection::Push, SyncDirection::Pull] {
        let output = fixture.sync(None, direction).expect("sync").output;
        assert_eq!(output, "prompt=0 askpass=never");
    }
}

#[test]
fn passwords_in_urls_show_up_nowhere() {
    // Prints what git prints for some errors, for example when it cannot resolve the host.
    let print = "sh -c 'echo to https://me:s3cret@git.example.com/a.git; exit $0'";
    let config = format!(
        "push_cmd = \"{print} 1 {{path}} {{branch}}\"\npull_cmd = \"{print} 0 {{path}} {{branch}}\"\n"
    );
    let fixture = Fixture::new(&config);

    let error = fixture.push(None).expect_err("exit 1");
    let output = fixture.pull(None).expect("exit 0").output;

    for text in [error, output] {
        assert!(text.contains("https://***@git.example.com/a.git"), "{text}");
        assert!(!text.contains("s3cret"), "{text}");
    }
}
