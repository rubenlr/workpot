#![allow(clippy::disallowed_methods)]

use std::path::PathBuf;
use workpot_core::AppContext;
use workpot_core::domain::GitState;
use workpot_core::services::git_state::GitRefreshResult;

/// Initialize a git repo using git2 (same pattern as git_state_test).
fn init_git_repo(parent: &std::path::Path, name: &str) -> (git2::Repository, PathBuf) {
    let repo_path = parent.join(name);
    let repo = git2::Repository::init(&repo_path).expect("git2::Repository::init");
    (repo, repo_path)
}

fn make_commit(repo: &git2::Repository, message: &str) -> git2::Oid {
    let workdir = repo.workdir().expect("workdir");
    let file_path = workdir.join("file.txt");
    std::fs::write(&file_path, b"hello\n").expect("write");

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
fn tray_refresh_all_git_state_refreshes_indexed_repos() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");

    let (repo_a, path_a) = init_git_repo(dir.path(), "repo-a");
    make_commit(&repo_a, "init a");
    let (repo_b, path_b) = init_git_repo(dir.path(), "repo-b");
    make_commit(&repo_b, "init b");

    ctx.register_manual(&path_a).expect("register a");
    ctx.register_manual(&path_b).expect("register b");

    let summary = ctx.refresh_all_git_state().expect("refresh");
    assert!(
        summary.refreshed >= 1,
        "expected refreshed >= 1, got {:?}",
        summary
    );
    assert_eq!(summary.errors, 0);

    let repos = ctx.list_repos().expect("list");
    assert_eq!(repos.len(), 2);
    assert!(
        repos.iter().all(|r| r.branch.is_some()),
        "expected branch populated after refresh"
    );
}

#[test]
fn tray_refresh_preserves_git_snapshot_on_hard_failure() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");

    let (repo, path) = init_git_repo(dir.path(), "repo-preserve");
    make_commit(&repo, "init");
    ctx.register_manual(&path).expect("register");
    let path_canon = path.canonicalize().expect("canonicalize");

    ctx.refresh_all_git_state().expect("initial refresh");
    let branch_before = ctx
        .list_repos()
        .expect("list")
        .into_iter()
        .find(|r| r.path == path_canon)
        .and_then(|r| r.branch)
        .expect("branch after initial refresh");

    std::fs::remove_dir_all(path_canon.join(".git")).expect("remove .git");

    let summary = ctx.refresh_all_git_state().expect("refresh after break");
    assert_eq!(summary.errors, 1);

    let record = ctx
        .list_repos()
        .expect("list")
        .into_iter()
        .find(|r| r.path == path_canon)
        .expect("repo row");
    assert_eq!(record.branch, Some(branch_before));
    assert!(record.git_state_error.is_some());
}

#[test]
fn persist_git_refresh_results_counts_refreshed_errors_and_dirty() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");

    let (repo_ok, path_ok) = init_git_repo(dir.path(), "repo-ok");
    make_commit(&repo_ok, "init");
    let (repo_dirty, path_dirty) = init_git_repo(dir.path(), "repo-dirty");
    make_commit(&repo_dirty, "init");
    ctx.register_manual(&path_ok).expect("register ok");
    ctx.register_manual(&path_dirty).expect("register dirty");

    let path_ok_key = path_ok.canonicalize().expect("canon").display().to_string();
    let path_dirty_key = path_dirty
        .canonicalize()
        .expect("canon")
        .display()
        .to_string();

    let results = vec![
        GitRefreshResult {
            path: path_ok_key,
            state: GitState {
                branch: Some("main".to_string()),
                head_commit: None,
                is_dirty: Some(false),
                ahead: None,
                behind: None,
                error: None,
            },
            fetch_error: None,
        },
        GitRefreshResult {
            path: path_dirty_key,
            state: GitState {
                branch: Some("main".to_string()),
                head_commit: None,
                is_dirty: Some(true),
                ahead: None,
                behind: None,
                error: None,
            },
            fetch_error: None,
        },
        GitRefreshResult {
            path: "/tmp/missing-repo".to_string(),
            state: GitState {
                branch: None,
                head_commit: None,
                is_dirty: None,
                ahead: None,
                behind: None,
                error: Some("hard fail".to_string()),
            },
            fetch_error: None,
        },
    ];

    let summary = ctx.persist_git_refresh_results(results).expect("persist");
    assert_eq!(summary.refreshed, 2);
    assert_eq!(
        summary.errors, 0,
        "missing path is pruned, not counted as error"
    );
    assert!(summary.any_dirty);
}

/// Manual UAT: `cargo test -p workpot-core --test tray_refresh_test manual_open_refresh -- --ignored --nocapture`
#[test]
#[ignore = "manual: uses live ~/.config/workpot database"]
fn manual_open_refresh_prunes_missing_path() {
    let ctx = AppContext::open().expect("open");
    let before = ctx
        .list_repos()
        .expect("list")
        .iter()
        .filter(|r| r.path.to_string_lossy().contains("uat-repo"))
        .count();
    assert!(
        before > 0,
        "seed with: workpot repo add <path> && rm -rf <path>"
    );

    let summary = ctx.refresh_all_git_state().expect("refresh");
    assert_eq!(summary.errors, 0);

    let after = ctx
        .list_repos()
        .expect("list")
        .iter()
        .filter(|r| r.path.to_string_lossy().contains("uat-repo"))
        .count();
    assert_eq!(
        after, 0,
        "missing path row should be pruned after tray refresh"
    );
}

#[test]
fn refresh_all_prunes_missing_repo_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");

    let (repo, path) = init_git_repo(dir.path(), "gone");
    make_commit(&repo, "init");
    ctx.register_manual(&path).expect("register");
    let path_canon = path.canonicalize().expect("canonicalize");

    std::fs::remove_dir_all(&path).expect("remove repo directory");

    let summary = ctx.refresh_all_git_state().expect("refresh");
    assert_eq!(summary.errors, 0);
    assert_eq!(summary.refreshed, 0);

    let repos = ctx.list_repos().expect("list");
    assert!(
        !repos.iter().any(|r| r.path == path_canon),
        "stale row should be pruned"
    );
}
