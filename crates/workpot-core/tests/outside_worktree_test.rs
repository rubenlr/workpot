//! Linked worktrees that lie outside every watch root, of a bare repo that lies inside one.
#![allow(clippy::disallowed_methods)]

mod common;

use common::{add_worktree, git_in, make_bare};
use std::path::{Path, PathBuf};
use workpot_core::WorkpotError;
use workpot_core::domain::{Config, RepoRecord};
use workpot_core::infra::store;
use workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary;
use workpot_core::services::{catalog, local_catalog_sync, org};

struct Fixture {
    dir: tempfile::TempDir,
    conn: rusqlite::Connection,
    config: Config,
    /// In the watch root.
    bare: PathBuf,
    /// Outside of it.
    worktree: PathBuf,
}

impl Fixture {
    /// Synced once, and the worktree then given a tag, a note, an alias and a pin.
    fn annotated() -> Self {
        let fixture = Self::new();
        let summary = fixture.sync();
        assert_eq!((summary.added, summary.removed), (2, 0));
        let (conn, key) = (&fixture.conn, fixture.worktree_key());
        org::add_tag(conn, &key, "review").expect("tag");
        org::set_notes(conn, &key, Some("half done")).expect("note");
        org::set_alias(conn, &key, Some("topic")).expect("alias");
        org::set_pin(conn, &key, true, 1).expect("pin");
        fixture
    }

    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canonicalize");
        let (root, elsewhere) = (base.join("watch"), base.join("elsewhere"));
        for folder in [&root, &elsewhere] {
            std::fs::create_dir(folder).expect("create folder");
        }
        let bare = make_bare(&root, "store");
        let worktree = elsewhere.join("checkout");
        add_worktree(&bare, &worktree, "topic");
        let config = Config {
            watch_roots: vec![root],
            fetch: String::new(),
            ..Config::default()
        };
        Self {
            conn: store::open_connection(&base.join("workpot.db")).expect("open db"),
            dir,
            config,
            bare,
            worktree,
        }
    }

    fn worktree_key(&self) -> String {
        self.worktree.display().to_string()
    }

    fn root(&self) -> &Path {
        &self.config.watch_roots[0]
    }

    fn sync(&self) -> LocalCatalogSyncSummary {
        local_catalog_sync::run_full_connection(&self.conn, &self.config).expect("sync")
    }

    fn repos(&self) -> Vec<RepoRecord> {
        catalog::list_repos(&self.conn).expect("list repos")
    }

    fn paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = self.repos().into_iter().map(|repo| repo.path).collect();
        paths.sort();
        paths
    }

    fn assert_nothing_changes(&self) {
        let summary = self.sync();
        assert_eq!((summary.added, summary.removed), (0, 0));
        let repos = self.repos();
        let repo = repos
            .iter()
            .find(|repo| repo.path == self.worktree)
            .expect("the worktree is in the catalog");
        assert_eq!(repo.tags, ["review"]);
        assert_eq!(repo.notes.as_deref(), Some("half done"));
        assert_eq!(repo.alias.as_deref(), Some("topic"));
        assert!(repo.pinned);
    }

    fn assert_worktree_goes(&self) {
        let summary = self.sync();
        assert_eq!((summary.added, summary.removed), (0, 1));
        assert_eq!(self.paths(), std::slice::from_ref(&self.bare));
    }
}

#[test]
fn repeated_syncs_keep_the_worktree_and_what_the_user_wrote_about_it() {
    let fixture = Fixture::annotated();

    for _ in 0..3 {
        fixture.assert_nothing_changes();
    }
}

/// As when a volume is not mounted.
#[test]
fn a_missing_watch_root_keeps_its_repos_and_the_worktree() {
    let fixture = Fixture::annotated();
    let paths = fixture.paths();
    let moved = fixture.dir.path().join("unmounted");

    std::fs::rename(fixture.root(), &moved).expect("move root away");
    for _ in 0..2 {
        fixture.assert_nothing_changes();
        assert_eq!(fixture.paths(), paths);
    }
    std::fs::rename(&moved, fixture.root()).expect("move root back");

    fixture.assert_nothing_changes();
    assert_eq!(fixture.paths(), paths);
}

#[test]
fn a_bare_repo_that_cannot_be_read_keeps_the_worktree() {
    let fixture = Fixture::annotated();
    let config_file = fixture.bare.join("config");
    let intact = std::fs::read(&config_file).expect("read git config");

    std::fs::write(&config_file, "[broken").expect("break git config");
    fixture.assert_nothing_changes();
    std::fs::write(&config_file, intact).expect("repair git config");

    fixture.assert_nothing_changes();
}

#[test]
fn the_worktree_goes_when_the_watch_root_leaves_the_configuration() {
    let mut fixture = Fixture::annotated();
    fixture.config.watch_roots.clear();

    let summary = fixture.sync();

    assert_eq!((summary.added, summary.removed), (0, 2));
    assert_eq!(fixture.paths(), Vec::<PathBuf>::new());
}

#[test]
fn the_worktree_goes_when_its_folder_is_deleted() {
    let fixture = Fixture::annotated();
    std::fs::remove_dir_all(&fixture.worktree).expect("delete worktree");

    fixture.assert_worktree_goes();
}

#[test]
fn the_worktree_goes_when_the_bare_repo_no_longer_lists_it() {
    let fixture = Fixture::annotated();
    std::fs::remove_dir_all(fixture.bare.join("worktrees")).expect("forget worktrees");
    assert!(fixture.worktree.exists());

    fixture.assert_worktree_goes();
}

#[test]
fn the_worktree_goes_when_the_bare_repo_is_deleted() {
    let fixture = Fixture::annotated();
    std::fs::remove_dir_all(&fixture.bare).expect("delete bare repo");

    let summary = fixture.sync();

    assert_eq!((summary.added, summary.removed), (0, 2));
}

#[test]
fn the_worktree_goes_when_the_bare_repo_is_excluded() {
    let mut fixture = Fixture::annotated();
    fixture.config.excludes.push("**/store.git".into());

    let summary = fixture.sync();

    assert_eq!((summary.added, summary.removed), (0, 2));
}

#[test]
fn a_hidden_worktree_is_neither_shown_nor_removed() {
    let fixture = Fixture::annotated();
    let hide = "UPDATE locations SET excluded = 1 WHERE path = ?1";
    let hidden = fixture.conn.execute(hide, [fixture.worktree_key()]);
    assert_eq!(hidden.expect("hide"), 1);

    let summary = fixture.sync();
    assert_eq!((summary.added, summary.removed), (0, 0));
    assert_eq!(fixture.paths(), std::slice::from_ref(&fixture.bare));

    let sql = "SELECT COUNT(*) FROM locations WHERE excluded = 1";
    let count: i64 = fixture
        .conn
        .query_row(sql, [], |row| row.get(0))
        .expect("count");
    assert_eq!(count, 1);
}

#[test]
fn the_worktree_counts_towards_the_repo_limit() {
    let mut fixture = Fixture::annotated();
    fixture.config.limits.max_repos = 2;
    fixture.assert_nothing_changes();

    git_in(fixture.root(), &["init", "-q", "one-too-many"]);
    let error = local_catalog_sync::run_full_connection(&fixture.conn, &fixture.config)
        .expect_err("over the limit");
    assert!(
        matches!(
            error,
            WorkpotError::LocalCatalogSyncCapExceeded {
                projected: 3,
                max: 2
            }
        ),
        "{error:?}"
    );

    // The plan frees a place and takes it in the same run.
    std::fs::remove_dir_all(&fixture.worktree).expect("delete worktree");
    let summary = fixture.sync();
    assert_eq!((summary.added, summary.removed), (1, 1));
    assert_eq!(fixture.repos().len(), 2);
}
