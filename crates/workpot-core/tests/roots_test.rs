#![allow(clippy::disallowed_methods)]

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use workpot_core::domain::Config;
use workpot_core::{AppContext, WorkpotError};

fn git_worktree(parent: &Path, name: &str) -> PathBuf {
    let repo = parent.join(name);
    fs::create_dir_all(&repo).expect("repo dir");
    let status = common::git_cmd()
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed for {}", repo.display());
    repo
}

fn empty_config_marker() -> &'static str {
    "watch_roots = []\nexcludes = []\n"
}

#[test]
fn default_limits_deserialize() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    assert_eq!(ctx.config().expect("config").limits.max_watch_roots, 100);
    assert_eq!(ctx.config().expect("config").limits.max_repos, 1000);
}

#[test]
fn config_validate_rejects_watch_roots_hard_max() {
    let mut config = Config::default();
    config.limits.max_watch_roots = 5001;
    let err = config.validate().expect_err("validate should fail");
    assert!(err.contains("max_watch_roots"));
    assert!(err.contains("5000"));
}

#[test]
fn limits_reject_over_hard_max() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        "[limits]\nmax_repos = 25000\nwatch_roots = []\nexcludes = []\n",
    )
    .expect("write config");

    assert!(matches!(
        AppContext::open_with_paths(config_path, db_path),
        Err(WorkpotError::Config(_))
    ));
}

#[test]
fn roots_add_persists_watch_root_on_disk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let watch_parent = dir.path().join("roots");
    fs::create_dir_all(&watch_parent).expect("watch parent");
    git_worktree(&watch_parent, "nested-repo");

    let ctx = AppContext::open_with_paths(config_path.clone(), db_path).expect("open");
    ctx.roots_add(&watch_parent).expect("roots_add");

    let on_disk = fs::read_to_string(&config_path).expect("read config");
    let watch_canon = watch_parent.canonicalize().expect("canonicalize watch");
    assert!(
        on_disk.contains(watch_canon.to_str().expect("utf-8 path")),
        "watch root must be saved to config.toml before/during scan: {on_disk}"
    );
}

#[test]
fn roots_add_rolls_back_on_index_cap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        "watch_roots = []\nexcludes = []\n\n[limits]\nmax_repos = 1\nmax_watch_roots = 100\n",
    )
    .expect("write config");

    let watch_parent = dir.path().join("roots");
    fs::create_dir_all(&watch_parent).expect("watch parent");
    git_worktree(&watch_parent, "repo-one");
    git_worktree(&watch_parent, "repo-two");

    let ctx = AppContext::open_with_paths(config_path.clone(), db_path).expect("open");
    let err = ctx.roots_add(&watch_parent).expect_err("cap should fail");
    assert!(
        matches!(err, WorkpotError::LocalCatalogSyncCapExceeded { .. }),
        "expected LocalCatalogSyncCapExceeded, got {err:?}"
    );

    let on_disk = fs::read_to_string(&config_path).expect("read config");
    let watch_canon = watch_parent.canonicalize().expect("canonicalize watch");
    assert!(
        !on_disk.contains(watch_canon.to_str().expect("utf-8 path")),
        "watch root must be rolled back from config on cap failure: {on_disk}"
    );

    let repos = ctx.list_repos().expect("list");
    assert!(
        repos.is_empty(),
        "scan repos from failed roots_add must be pruned, got {:?}",
        repos
    );
}

#[test]
fn roots_add_triggers_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let watch_parent = dir.path().join("roots");
    fs::create_dir_all(&watch_parent).expect("watch parent");
    let nested = git_worktree(&watch_parent, "nested-repo");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    ctx.roots_add(&watch_parent).expect("roots_add");

    let repos = ctx.list_repos().expect("list");
    let nested_canon = nested.canonicalize().expect("canonicalize");
    assert!(
        repos.iter().any(|r| r.path == nested_canon),
        "expected indexed repo under new watch root"
    );
}

#[test]
fn config_validate_rejects_excess_watch_roots() {
    let mut config = Config::default();
    config.limits.max_watch_roots = 2;
    config.watch_roots = vec![
        PathBuf::from("/tmp/workpot-root-a"),
        PathBuf::from("/tmp/workpot-root-b"),
        PathBuf::from("/tmp/workpot-root-c"),
    ];
    let err = config.validate().expect_err("validate should fail");
    assert!(err.contains("watch_roots count"));
}

#[test]
fn roots_remove_skip_prune_keeps_repos() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let watch_root = dir.path().join("watch");
    fs::create_dir_all(&watch_root).expect("watch root");
    let under = git_worktree(&watch_root, "repo-under");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    ctx.roots_add(&watch_root).expect("add watch");
    let under_canon = under.canonicalize().expect("canonicalize under");

    ctx.roots_remove(&watch_root, true)
        .expect("remove watch root without prune");

    let repos = ctx.list_repos().expect("list after skip-prune remove");
    assert!(
        repos.iter().any(|r| r.path == under_canon),
        "skip-prune must keep indexed repos under removed root"
    );
    assert!(
        ctx.roots_list().expect("roots").is_empty(),
        "watch root should be removed from config"
    );
}

#[test]
fn roots_remove_prunes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let watch_root = dir.path().join("watch");
    fs::create_dir_all(&watch_root).expect("watch root");
    let under = git_worktree(&watch_root, "repo-under");

    let sibling_root = dir.path().join("sibling");
    fs::create_dir_all(&sibling_root).expect("sibling root");
    let sibling_repo = git_worktree(&sibling_root, "repo-sibling");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    ctx.roots_add(&watch_root).expect("add watch");
    ctx.register_manual(&sibling_repo).expect("manual sibling");

    let under_canon = under.canonicalize().expect("canonicalize under");
    let sibling_canon = sibling_repo.canonicalize().expect("canonicalize sibling");

    ctx.roots_remove(&watch_root, false)
        .expect("remove watch root");

    let repos = ctx.list_repos().expect("list after prune");
    assert!(
        !repos.iter().any(|r| r.path == under_canon),
        "repo under removed root should be pruned"
    );
    assert!(
        repos.iter().any(|r| r.path == sibling_canon),
        "sibling repo outside removed root prefix must remain"
    );
}

#[test]
fn roots_add_rejects_duplicate_watch_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let watch_parent = dir.path().join("roots");
    fs::create_dir_all(&watch_parent).expect("watch parent");
    git_worktree(&watch_parent, "nested-repo");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    ctx.roots_add(&watch_parent).expect("first add");
    assert!(matches!(
        ctx.roots_add(&watch_parent),
        Err(WorkpotError::WatchRootAlreadyExists(_))
    ));
}

#[test]
fn roots_remove_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let missing = dir.path().join("no-such-watch-root");
    fs::create_dir_all(&missing).expect("dir for canonicalize");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    assert!(matches!(
        ctx.roots_remove(&missing, false),
        Err(WorkpotError::WatchRootNotFound(_))
    ));
}

#[test]
fn reload_config_picks_up_disk_edits() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let ctx = AppContext::open_with_paths(config_path.clone(), db_path).expect("open");
    assert!(ctx.config().expect("config").watch_roots.is_empty());

    let new_root = dir.path().join("from-disk");
    fs::create_dir_all(&new_root).expect("new root dir");
    let new_root_str = new_root.to_str().expect("utf8 path");
    fs::write(
        &config_path,
        format!(
            "watch_roots = [\"{new_root_str}\"]\nexcludes = [\"/tmp/workpot-reload-exclude/**\"]\n"
        ),
    )
    .expect("rewrite config");

    ctx.reload_config().expect("reload");
    assert_eq!(ctx.config().expect("config").watch_roots.len(), 1);
    assert_eq!(
        ctx.config().expect("config").watch_roots[0]
            .canonicalize()
            .expect("canonicalize"),
        new_root.canonicalize().expect("canonicalize new root")
    );
    assert!(
        ctx.config()
            .expect("config")
            .excludes
            .iter()
            .any(|e| e.contains("workpot-reload-exclude")),
        "reload must load excludes from disk"
    );
}

#[test]
fn roots_add_rejects_nonexistent_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let missing = dir.path().join("no-such-watch-root");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    assert!(matches!(
        ctx.roots_add(&missing),
        Err(WorkpotError::InvalidPath(msg)) if msg.contains("does not exist")
    ));
}

#[test]
fn roots_add_rejects_file_not_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let file_path = dir.path().join("not-a-dir");
    fs::write(&file_path, "file").expect("write file");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    assert!(matches!(
        ctx.roots_add(&file_path),
        Err(WorkpotError::InvalidPath(msg)) if msg.contains("not a directory")
    ));
}

#[test]
fn roots_add_rejects_when_at_max_watch_roots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        "watch_roots = []\nexcludes = []\n\n[limits]\nmax_watch_roots = 1\nmax_repos = 1000\n",
    )
    .expect("write config");

    let root_a = dir.path().join("root-a");
    let root_b = dir.path().join("root-b");
    fs::create_dir_all(&root_a).expect("root a");
    fs::create_dir_all(&root_b).expect("root b");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    ctx.roots_add(&root_a).expect("first root");
    assert!(matches!(
        ctx.roots_add(&root_b),
        Err(WorkpotError::LimitsExceeded(_))
    ));
}

#[cfg(unix)]
mod readonly_config {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn set_dir_readonly(path: &Path, readonly: bool) {
        let mut perms = fs::metadata(path).expect("metadata").permissions();
        perms.set_mode(if readonly { 0o555 } else { 0o755 });
        fs::set_permissions(path, perms).expect("set_permissions");
    }

    #[test]
    fn roots_add_rolls_back_when_config_save_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        let db_path = dir.path().join("workpot.db");
        fs::write(&config_path, empty_config_marker()).expect("write config");

        let watch_parent = dir.path().join("roots");
        fs::create_dir_all(&watch_parent).expect("watch parent");

        let ctx = AppContext::open_with_paths(config_path.clone(), db_path).expect("open");
        set_dir_readonly(dir.path(), true);

        let result = ctx.roots_add(&watch_parent);
        set_dir_readonly(dir.path(), false);

        assert!(result.is_err(), "save_config should fail on read-only dir");
        assert!(
            ctx.roots_list().expect("roots").is_empty(),
            "in-memory watch_roots must roll back after save failure"
        );
        let watch_canon = watch_parent.canonicalize().expect("canonicalize");
        let on_disk = fs::read_to_string(&config_path).expect("read config");
        assert!(
            !on_disk.contains(watch_canon.to_str().expect("utf-8")),
            "config on disk must not contain failed watch root: {on_disk}"
        );
    }

    #[test]
    fn roots_remove_rolls_back_when_config_save_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        let db_path = dir.path().join("workpot.db");
        fs::write(&config_path, empty_config_marker()).expect("write config");

        let watch_root = dir.path().join("watch");
        fs::create_dir_all(&watch_root).expect("watch root");

        let ctx = AppContext::open_with_paths(config_path.clone(), db_path).expect("open");
        ctx.roots_add(&watch_root).expect("add watch root");
        let watch_canon = watch_root.canonicalize().expect("canonicalize");

        set_dir_readonly(dir.path(), true);
        let result = ctx.roots_remove(&watch_root, true);
        set_dir_readonly(dir.path(), false);

        assert!(result.is_err(), "save_config should fail on read-only dir");
        assert_eq!(ctx.roots_list().expect("roots").len(), 1);
        assert_eq!(
            ctx.roots_list().expect("roots")[0]
                .canonicalize()
                .expect("canonicalize stored root"),
            watch_canon
        );
        let on_disk = fs::read_to_string(&config_path).expect("read config");
        assert!(
            on_disk.contains(watch_canon.to_str().expect("utf-8")),
            "config on disk must still contain watch root after failed remove: {on_disk}"
        );
    }
}

#[test]
fn roots_remove_rolls_back_when_prune_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(&config_path, empty_config_marker()).expect("write config");

    let watch_root = dir.path().join("watch");
    fs::create_dir_all(&watch_root).expect("watch root");
    git_worktree(&watch_root, "repo-under");

    let ctx = AppContext::open_with_paths(config_path.clone(), db_path.clone()).expect("open");
    ctx.roots_add(&watch_root).expect("add watch");
    let watch_canon = watch_root.canonicalize().expect("canonicalize");

    let lock_conn = rusqlite::Connection::open(&db_path).expect("lock conn");
    lock_conn
        .execute("DROP TABLE locations", [])
        .expect("drop locations to force prune failure");

    let result = ctx.roots_remove(&watch_root, false);
    assert!(
        result.is_err(),
        "prune should fail when locations table is gone"
    );

    assert_eq!(ctx.roots_list().expect("roots").len(), 1);
    assert_eq!(
        ctx.roots_list().expect("roots")[0]
            .canonicalize()
            .expect("canonicalize stored root"),
        watch_canon
    );
    let on_disk = fs::read_to_string(&config_path).expect("read config");
    assert!(
        on_disk.contains(watch_canon.to_str().expect("utf-8")),
        "config on disk must restore watch root after prune rollback: {on_disk}"
    );
}

fn open_app(dir: &Path) -> AppContext {
    let config_path = dir.join("config.toml");
    fs::write(&config_path, empty_config_marker()).expect("write config");
    AppContext::open_with_paths(config_path, dir.join("workpot.db")).expect("open")
}

/// A folder below `dir`, as the catalog names it.
fn folder(dir: &Path, name: &str) -> PathBuf {
    let path = dir.join(name);
    fs::create_dir_all(&path).expect("create folder");
    path.canonicalize().expect("canonicalize folder")
}

fn repo_paths(ctx: &AppContext) -> Vec<PathBuf> {
    let repos = ctx.list_repos().expect("list repos");
    repos.into_iter().map(|repo| repo.path).collect()
}

/// A bare repo in `bare_root` with a linked worktree in `worktree_folder`.
fn bare_repo_with_worktree(bare_root: &Path, worktree_folder: &Path) -> (PathBuf, PathBuf) {
    let bare = common::make_bare(bare_root, "store");
    let worktree = worktree_folder.join("checkout");
    common::add_worktree(&bare, &worktree, "topic");
    (bare, worktree)
}

#[test]
fn roots_remove_prunes_the_outside_worktree_of_a_bare_repo_under_the_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = open_app(dir.path());
    let root = folder(dir.path(), "watch");
    let (bare, worktree) = bare_repo_with_worktree(&root, &folder(dir.path(), "elsewhere"));
    ctx.roots_add(&root).expect("add root");
    let mut added = repo_paths(&ctx);
    added.sort();
    assert_eq!(added, [worktree, bare]);

    ctx.roots_remove(&root, false).expect("remove root");

    assert_eq!(repo_paths(&ctx), Vec::<PathBuf>::new());
}

#[test]
fn roots_remove_keeps_a_worktree_that_another_root_still_accounts_for() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = open_app(dir.path());
    let bare_root = folder(dir.path(), "bare");
    let worktree_root = folder(dir.path(), "worktrees");
    let (bare, worktree) = bare_repo_with_worktree(&bare_root, &worktree_root);
    ctx.roots_add(&bare_root).expect("add bare root");
    ctx.roots_add(&worktree_root).expect("add worktree root");
    let worktree_key = worktree.display().to_string();
    ctx.set_tags(&worktree_key, &["kept"]).expect("tag");

    // Its bare repo stays under a root, and that brings it in.
    ctx.roots_remove(&worktree_root, false)
        .expect("remove worktree root");
    assert!(repo_paths(&ctx).contains(&worktree));

    // It lies under a root itself.
    ctx.roots_add(&worktree_root)
        .expect("add worktree root again");
    ctx.roots_remove(&bare_root, false)
        .expect("remove bare root");
    assert_eq!(repo_paths(&ctx), std::slice::from_ref(&worktree));
    assert!(!repo_paths(&ctx).contains(&bare));

    let summary = ctx.run_sync().expect("sync");
    assert_eq!((summary.added, summary.removed), (0, 0));
    assert_eq!(
        ctx.list_tags_for_repo(&worktree_key).expect("tags"),
        ["kept"]
    );
}

#[test]
fn roots_remove_accepts_a_root_whose_folder_is_gone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ctx = open_app(dir.path());
    let root = folder(dir.path(), "watch");
    bare_repo_with_worktree(&root, &folder(dir.path(), "elsewhere"));
    ctx.roots_add(&root).expect("add root");
    fs::remove_dir_all(&root).expect("delete root");

    ctx.roots_remove(&root, false).expect("remove root");

    assert_eq!(ctx.roots_list().expect("roots"), Vec::<PathBuf>::new());
    assert_eq!(repo_paths(&ctx), Vec::<PathBuf>::new());
}
