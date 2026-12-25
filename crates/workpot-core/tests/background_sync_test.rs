#![allow(clippy::disallowed_methods)]

//! A full sync that nobody has asked for: what it leaves out, how it stops, and what it leaves
//! behind for `workpot status`.

mod common;

use common::{CloneEnv, clone_env, git_in, listing_for, set_policy};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use workpot_core::WorkpotError;
use workpot_core::domain::Config;
use workpot_core::domain::config::{ClonePolicy, GitProtocol};
use workpot_core::services::catalog_status::{FailedClone, SyncResult};
use workpot_core::services::remotes::RemotePatch;

fn sync(env: &CloneEnv) -> workpot_core::services::sync::FullSyncSummary {
    env.ctx.run_background_sync(0, &|| true).expect("sync")
}

fn failed_clones(env: &CloneEnv) -> Vec<FailedClone> {
    env.ctx.catalog_status().expect("status").failed_clones
}

/// Makes the last remote sync look old enough to list the hosts again.
fn always_list(env: &CloneEnv) {
    env.ctx
        .config_mut()
        .expect("config")
        .remote_sync_ttl_minutes = 0;
}

#[test]
fn it_respects_the_time_between_two_listings() {
    let env = clone_env(&["api"]);
    let calls = env.api.calls();

    assert_eq!(sync(&env).remote.skipped_ttl, 1);
    assert_eq!(env.api.calls(), calls, "listed a moment ago");

    always_list(&env);
    assert_eq!(sync(&env).remote.indexed, 1);
    assert_eq!(env.api.calls(), calls + 1);
}

/// Stops the sync at every point where it looks whether it may go on.
#[test]
fn sync_that_is_not_wanted_any_more_stops_and_leaves_no_failure() {
    let env = clone_env(&["api", "web"]);
    always_list(&env);
    let repo = env.dir.path().join("code");
    fs::create_dir(&repo).expect("mkdir");
    git_in(&repo, &["init", "-q", "-b", "main"]);
    env.ctx.register_manual(&repo).expect("add");
    set_policy(&env, ClonePolicy::Auto, true);

    let mut stops = 0;
    for may_go_on in 0.. {
        let asked = AtomicU32::new(0);
        let wanted = || asked.fetch_add(1, Ordering::SeqCst) < may_go_on;
        let outcome = env.ctx.run_background_sync(0, &wanted);

        let status = env.ctx.catalog_status().expect("status");
        assert_eq!(status.failed_clones, [], "after {may_go_on}");
        let failed = status
            .last_remote_syncs
            .iter()
            .any(|run| run.status == Some(SyncResult::Error));
        assert!(!failed, "after {may_go_on}: {status:?}");
        match outcome {
            Err(WorkpotError::Cancelled) => {
                assert_eq!(status.last_local_sync, None, "after {may_go_on}");
                stops += 1;
            }
            Ok(_) => {
                assert!(status.last_local_sync.is_some());
                break;
            }
            Err(e) => panic!("after {may_go_on}: {e}"),
        }
    }
    assert!(stops > 3, "{stops}");
    for name in ["api", "web"] {
        assert!(env.clone_root.join(name).join(".git").is_dir(), "{name}");
    }
}

/// Otherwise the clones that are still missing would have to wait until the hosts are listed again.
#[test]
fn next_sync_finishes_what_a_stopped_one_has_left() {
    for may_go_on in 0.. {
        let env = clone_env(&["api"]);
        always_list(&env);
        set_policy(&env, ClonePolicy::Auto, true);
        let forget = env.ctx.db().with_write(|conn| {
            conn.execute("DELETE FROM remote_sync_runs", [])?;
            Ok(())
        });
        forget.expect("forget the first listing");
        let asked = AtomicU32::new(0);
        let wanted = || asked.fetch_add(1, Ordering::SeqCst) < may_go_on;
        let outcome = env.ctx.run_background_sync(0, &wanted);
        env.ctx
            .config_mut()
            .expect("config")
            .remote_sync_ttl_minutes = 60;

        sync(&env);

        let clone = env.clone_root.join("api/.git");
        assert!(clone.is_dir(), "stopped after {may_go_on}");
        if outcome.is_ok() {
            return;
        }
    }
}

#[test]
fn only_a_sync_of_the_user_removes_added_repos_that_are_missing() {
    let env = clone_env(&[]);
    let (repo, elsewhere) = (env.dir.path().join("code"), env.dir.path().join("moved"));
    fs::create_dir(&repo).expect("mkdir");
    git_in(&repo, &["init", "-q", "-b", "main"]);
    env.ctx.register_manual(&repo).expect("add");
    let listed = || env.ctx.list_repos().expect("list").len();

    fs::rename(&repo, &elsewhere).expect("disconnect the drive");
    assert_eq!(sync(&env).local.removed, 0);
    assert_eq!(listed(), 1);

    assert_eq!(env.ctx.run_sync().expect("sync").removed, 1);
    assert_eq!(listed(), 0);
}

#[test]
fn background_fetch_leaves_fetch_head_alone() {
    let env = clone_env(&["api"]);
    let repo = env.dir.path().join("work");
    let url = env.bares[0].to_str().expect("utf8");
    git_in(
        env.dir.path(),
        &["clone", "-q", url, repo.to_str().expect("utf8")],
    );
    env.ctx.register_manual(&repo).expect("add");
    env.ctx.config_mut().expect("config").fetch = Config::default().fetch;
    git_in(&repo, &["fetch", "-q", "origin", "main"]);
    let fetch_head = || fs::read_to_string(repo.join(".git/FETCH_HEAD")).expect("FETCH_HEAD");
    // As if it were another branch, which the user is about to merge.
    fs::write(repo.join(".git/FETCH_HEAD"), "of the user").expect("write");

    let summary = sync(&env).local;

    assert_eq!((summary.git_errors, summary.warnings), (0, Vec::new()));
    assert_eq!(fetch_head(), "of the user");
}

#[test]
fn failed_clone_is_remembered_until_one_succeeds() {
    let env = clone_env(&["api", "web"]);
    always_list(&env);
    set_policy(&env, ClonePolicy::Auto, false);
    let elsewhere = env.dir.path().join("elsewhere");
    fs::rename(&env.bares[0], &elsewhere).expect("break the remote");

    assert_eq!(sync(&env).remote.cloned, 1);
    let failed = failed_clones(&env);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0].remote, "acme");
    assert_eq!(failed[0].full_path, "acme/platform/api");
    assert!(failed[0].reason.contains("clone failed"), "{failed:?}");

    // A sync that does not try leaves it as it is.
    env.ctx
        .config_mut()
        .expect("config")
        .remote_sync_ttl_minutes = 60;
    sync(&env);
    assert_eq!(failed_clones(&env), failed);

    fs::rename(&elsewhere, &env.bares[0]).expect("mend the remote");
    always_list(&env);
    assert_eq!(sync(&env).remote.cloned, 1);
    assert_eq!(failed_clones(&env), []);
}

#[test]
fn failed_clone_is_forgotten_when_the_user_clones_or_wants_no_clones() {
    let env = clone_env(&["api"]);
    always_list(&env);
    set_policy(&env, ClonePolicy::Auto, false);
    let elsewhere = env.dir.path().join("elsewhere");
    fs::rename(&env.bares[0], &elsewhere).expect("break the remote");
    sync(&env);
    assert_eq!(failed_clones(&env).len(), 1);

    set_policy(&env, ClonePolicy::Manual, false);
    assert_eq!(failed_clones(&env), []);
    set_policy(&env, ClonePolicy::Auto, false);
    assert_eq!(failed_clones(&env).len(), 1);

    fs::rename(&elsewhere, &env.bares[0]).expect("mend the remote");
    let clone = env.ctx.clone_remote("api").expect("clone");
    assert_eq!(failed_clones(&env), []);
    env.ctx.remove_repo(&clone.local_path).expect("remove");
    let stored: Option<String> = env
        .ctx
        .db()
        .with_read(|conn| {
            Ok(conn.query_row("SELECT clone_error FROM remote_repos", [], |row| row.get(0))?)
        })
        .expect("stored");
    assert_eq!(stored, None, "not only hidden");
}

#[test]
fn reason_of_a_failed_clone_holds_no_credentials() {
    let env = clone_env(&["api"]);
    always_list(&env);
    set_policy(&env, ClonePolicy::Auto, false);
    // Nothing listens there.
    let url = "http://someone:hunter2@127.0.0.1:1/acme/api.git";
    let listing = listing_for(&["api"], &[PathBuf::from(url)]);
    env.api.set_listing(Ok(listing));
    env.ctx
        .remotes_set(
            "acme",
            RemotePatch {
                protocol: Some(Some(GitProtocol::Https)),
                ..RemotePatch::default()
            },
        )
        .expect("protocol");

    sync(&env);

    let failed = failed_clones(&env);
    assert_eq!(failed.len(), 1);
    let reason = &failed[0].reason;
    assert!(reason.contains("127.0.0.1"), "{reason}");
    assert!(!reason.contains("hunter2"), "{reason}");
}
