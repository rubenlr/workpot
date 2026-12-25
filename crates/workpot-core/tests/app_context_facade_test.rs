#![allow(clippy::disallowed_methods)]

mod common;

use std::fs;
use std::path::PathBuf;
use workpot_core::{AppContext, version};

fn git_worktree(parent: &std::path::Path, name: &str) -> PathBuf {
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

#[test]
fn version_returns_crate_version() {
    assert!(!version().is_empty());
}

#[test]
fn database_path_and_excludes_list_accessors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    fs::write(
        &config_path,
        "watch_roots = []\nexcludes = [\"/tmp/workpot-exclude/**\"]\n",
    )
    .expect("write config");

    let ctx = AppContext::open_with_paths(config_path, db_path.clone()).expect("open");
    assert_eq!(ctx.database_path(), db_path.as_path());
    assert!(
        ctx.excludes_list()
            .expect("excludes")
            .iter()
            .any(|e| e.contains("workpot-exclude"))
    );
}

#[test]
fn org_facade_delegates_through_app_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");

    let repo_path = git_worktree(dir.path(), "org-facade");
    ctx.register_manual(&repo_path).expect("register");
    let path_key = repo_path
        .canonicalize()
        .expect("canon")
        .display()
        .to_string();

    for tag in ["backend", "infra", "cli"] {
        ctx.add_tag(&path_key, tag).expect("add_tag");
    }
    ctx.remove_tag(&path_key, "infra").expect("remove_tag");

    let tags = ctx.list_tags_for_repo(&path_key).expect("list tags");
    assert!(tags.contains(&"backend".to_string()));
    assert!(tags.contains(&"cli".to_string()));
    assert!(!tags.contains(&"infra".to_string()));

    ctx.set_notes(&path_key, Some("notes")).expect("set_notes");
    ctx.set_alias(&path_key, Some("my-alias"))
        .expect("set_alias");
    ctx.set_pin(&path_key, true).expect("set_pin");

    let repos = ctx.list_repos().expect("list");
    let row = repos
        .iter()
        .find(|r| r.path.display().to_string() == path_key)
        .expect("repo row");
    assert_eq!(row.notes.as_deref(), Some("notes"));
    assert_eq!(row.alias.as_deref(), Some("my-alias"));
    assert!(row.pinned);
}

#[test]
fn run_local_catalog_sync_keeps_manual_repo() {
    let dir = tempfile::tempdir().expect("tempdir");
    let config_path = dir.path().join("config.toml");
    let db_path = dir.path().join("workpot.db");
    let watch_root = dir.path().join("watch");
    fs::create_dir_all(&watch_root).expect("watch root");
    fs::write(
        &config_path,
        format!(
            "watch_roots = [\"{}\"]\nexcludes = []\n",
            watch_root.display()
        ),
    )
    .expect("write config");

    let ctx = AppContext::open_with_paths(config_path, db_path).expect("open");
    let repo_path = git_worktree(&watch_root, "phased-index");
    ctx.register_manual(&repo_path).expect("register");

    ctx.run_local_catalog_sync()
        .expect("run_local_catalog_sync");

    let repos = ctx.list_repos().expect("list");
    assert!(
        repos.iter().any(|r| r.name == "phased-index"),
        "indexed repo still present after phased run"
    );
}

#[test]
fn app_context_open_resolves_default_paths_under_home() {
    let home = tempfile::tempdir().expect("tempdir");
    // Linux reads the XDG variables before HOME, and CI runners set them.
    let env = [
        ("HOME", home.path().to_path_buf()),
        ("XDG_CONFIG_HOME", home.path().join(".config")),
        ("XDG_DATA_HOME", home.path().join(".local/share")),
    ];
    let previous = env.each_ref().map(|(key, _)| (*key, std::env::var_os(key)));
    for (key, value) in &env {
        unsafe { std::env::set_var(key, value) };
    }

    let run = std::panic::catch_unwind(|| {
        let ctx = AppContext::open().expect("open");
        let config_path = home.path().join(".config/workpot/config.toml");
        // The platform data directory differs by design: Application Support or XDG.
        let data_dir = if cfg!(target_os = "macos") {
            "Library/Application Support"
        } else {
            ".local/share"
        };
        let db_path = home.path().join(data_dir).join("workpot/workpot.db");
        assert_eq!(ctx.config_path(), config_path.as_path());
        assert_eq!(ctx.database_path(), db_path.as_path());
        assert!(config_path.is_file(), "open must create default config");
        assert!(db_path.is_file(), "open must create database");
    });

    for (key, value) in previous {
        match value {
            Some(value) => unsafe { std::env::set_var(key, value) },
            None => unsafe { std::env::remove_var(key) },
        }
    }

    run.expect("app_context_open test panicked");
}
