#![allow(clippy::disallowed_methods)]

//! What the catalog says about its repos and the last syncs.

mod common;

use common::gitlab_source;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use workpot_core::AppState;
use workpot_core::services::catalog_status::{
    LocalSyncRun, RemoteSyncRun, RepoCounts, RepoGitError, SyncResult,
};

fn open(directory: &TempDir) -> AppState {
    let config = directory.path().join("config.toml");
    std::fs::write(&config, "").expect("config");
    AppState::open_with_paths(config, directory.path().join("workpot.db")).expect("state")
}

fn seed(state: &AppState, sql: &str) {
    let seeded = state.db().with_write(|conn| Ok(conn.execute_batch(sql)?));
    seeded.expect(sql);
}

#[test]
fn empty_catalog_has_no_runs_and_nothing_to_count() {
    let directory = tempfile::tempdir().expect("tempdir");

    let status = open(&directory).catalog_status().expect("status");

    let nothing = RepoCounts {
        repos: 0,
        dirty: 0,
        ahead: 0,
        behind: 0,
        git_errors: Vec::new(),
    };
    assert_eq!(status.repos, nothing);
    assert_eq!(status.last_local_sync, None);
    assert_eq!(status.last_remote_syncs, []);
}

#[test]
fn repos_are_counted_as_the_last_refresh_has_stored_them() {
    let directory = tempfile::tempdir().expect("tempdir");
    let state = open(&directory);
    let mut sql = String::new();
    for (name, excluded, dirty, ahead, behind, error) in [
        ("clean", 0, "0", "0", "0", "NULL"),
        ("bare", 0, "NULL", "NULL", "NULL", "NULL"),
        ("all", 0, "1", "2", "3", "NULL"),
        ("ahead", 0, "0", "1", "0", "NULL"),
        (
            "broken",
            0,
            "NULL",
            "NULL",
            "NULL",
            "'\u{1b}[31mno https://me:pw@git.example.com/a'",
        ),
        ("excluded", 1, "1", "1", "1", "'boom'"),
    ] {
        sql += &format!(
            "INSERT INTO locations (path, name, registered_at, source, git_common_dir, excluded,
                                    is_dirty, ahead, behind, git_state_error)
             VALUES ('/no/{name}', '{name}', 1, 'manual', '', {excluded}, {dirty}, {ahead},
                     {behind}, {error});"
        );
    }
    seed(&state, &sql);

    let status = state.catalog_status().expect("status");

    let expected = RepoCounts {
        repos: 5,
        dirty: 1,
        ahead: 2,
        behind: 1,
        git_errors: vec![RepoGitError {
            path: "/no/broken".to_string(),
            name: "broken".to_string(),
            message: "no https://***@git.example.com/a".to_string(),
        }],
    };
    assert_eq!(status.repos, expected);
}

#[test]
fn last_local_sync_is_the_last_one_that_has_ended() {
    let directory = tempfile::tempdir().expect("tempdir");
    let state = open(&directory);
    seed(
        &state,
        "INSERT INTO local_catalog_sync_runs (started_at, finished_at, status, message) VALUES
             (10, 11, 'ok', NULL), (20, 22, 'cap_exceeded', 'too many'), (30, NULL, 'ok', NULL);",
    );

    let last = state.catalog_status().expect("status").last_local_sync;

    let expected = LocalSyncRun {
        status: SyncResult::Error,
        started_at: 20,
        finished_at: 22,
        error: Some("too many".to_string()),
    };
    assert_eq!(last, Some(expected));
}

#[test]
fn local_sync_has_ended_once_the_git_state_is_stored() {
    let directory = tempfile::tempdir().expect("tempdir");
    let state = open(&directory);
    // Of a service that was killed during a sync.
    seed(
        &state,
        "INSERT INTO local_catalog_sync_runs (started_at, status) VALUES (10, 'ok');",
    );

    state.run_local_catalog_sync().expect("sync");

    let last = state.catalog_status().expect("status").last_local_sync;
    let last = last.expect("a run");
    assert_eq!((last.status, last.error), (SyncResult::Ok, None));
    assert!(last.started_at > 10 && last.finished_at >= last.started_at);
    let left_open: i64 = state
        .db()
        .with_read(|conn| {
            Ok(conn.query_row(
                "SELECT COUNT(*) FROM local_catalog_sync_runs WHERE finished_at IS NULL",
                [],
                |row| row.get(0),
            )?)
        })
        .expect("runs");
    assert_eq!(left_open, 1, "nobody knows when the interrupted one ended");
}

/// The tray opens the catalog itself, so its sync can overlap one of the service.
#[test]
fn overlapping_sync_of_another_process_keeps_its_own_row() {
    let directory = tempfile::tempdir().expect("tempdir");
    let state = open(&directory);
    let path = |name: &str| directory.path().join(name);
    let repo = path("code/repo");
    std::fs::create_dir_all(&repo).expect("mkdir");
    common::git_in(&repo, &["init", "-q"]);
    // The fetch of a repo is a moment in the middle of a sync.
    let script =
        "touch \"$1/fetching\"\nwhile [ -d \"$1\" ] && [ ! -e \"$1/open\" ]; do sleep 0.02; done\n";
    std::fs::write(path("fetch.sh"), script).expect("script");
    {
        let mut config = state.config_mut().expect("config");
        config.watch_roots = vec![path("code")];
        config.fetch = format!(
            "/bin/sh {} {} {{path}}",
            path("fetch.sh").display(),
            directory.path().display()
        );
    }

    std::thread::scope(|scope| {
        let sync = scope.spawn(|| state.run_local_catalog_sync());
        let deadline = Instant::now() + Duration::from_secs(20);
        while !path("fetching").exists() {
            assert!(Instant::now() < deadline, "the sync does not fetch");
            std::thread::sleep(Duration::from_millis(5));
        }
        let other = "INSERT INTO local_catalog_sync_runs (started_at, finished_at, status, message)
                     VALUES (5, 6, 'error', 'boom'), (7, NULL, 'ok', NULL);";
        seed(&state, other);
        std::fs::write(path("open"), "").expect("open the gate");
        sync.join().expect("thread").expect("sync");
    });

    let last = state.catalog_status().expect("status").last_local_sync;
    assert_eq!(last.expect("a run").status, SyncResult::Ok);
    let open_since = state.db().with_read(|conn| {
        Ok(conn.query_row(
            "SELECT started_at FROM local_catalog_sync_runs WHERE finished_at IS NULL",
            [],
            |row| row.get::<_, i64>(0),
        )?)
    });
    assert_eq!(open_since.expect("one open run"), 7);
}

#[test]
fn every_remote_source_has_its_last_sync() {
    let directory = tempfile::tempdir().expect("tempdir");
    let state = open(&directory);
    for name in ["never", "failed"] {
        let clones = directory.path().join(name);
        let source = gitlab_source(name, &format!("acme/{name}"), &clones);
        state.config_mut().expect("config").remotes.push(source);
    }
    seed(
        &state,
        "INSERT INTO remote_sync_runs (source_id, started_at, finished_at, status, message) VALUES
             ('failed', 1, 2, 'ok', NULL),
             ('failed', 3, 4, 'error', 'no https://me:pw@git.example.com/a'),
             ('removed', 5, 6, 'ok', NULL);",
    );

    let last = state.catalog_status().expect("status").last_remote_syncs;

    let never = RemoteSyncRun {
        remote: "never".to_string(),
        status: None,
        finished_at: None,
        error: None,
    };
    let failed = RemoteSyncRun {
        remote: "failed".to_string(),
        status: Some(SyncResult::Error),
        finished_at: Some(4),
        error: Some("no https://***@git.example.com/a".to_string()),
    };
    assert_eq!(last, [never, failed]);
}

#[test]
fn status_does_not_wait_for_whoever_reads_the_catalog() {
    let directory = tempfile::tempdir().expect("tempdir");
    let state = open(&directory);

    // It would deadlock here if it needed the connection that this has.
    let status = state.db().with_read(|_| state.catalog_status());

    assert_eq!(status.expect("status").repos.repos, 0);
}
