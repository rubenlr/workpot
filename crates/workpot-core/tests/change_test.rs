#![allow(clippy::disallowed_methods)]

//! What the listener is told: every change of the stored data, once it is committed, and nothing
//! when nothing changes.

mod common;

use common::{clone_env, git_in, listing_for, make_bare, set_policy};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use workpot_core::domain::RepoChange::{Added, Branches, Record, Removed, Worktrees};
use workpot_core::domain::config::ClonePolicy;
use workpot_core::domain::{Change, RepoChange};
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_core::{AppState, Result, WorkpotError};

/// Far more than anything here takes; reached only when something hangs.
const HANG: Duration = Duration::from_secs(20);

struct Scene {
    directory: tempfile::TempDir,
    state: AppState,
    told: Receiver<Change>,
}

fn listen(state: AppState) -> (AppState, Receiver<Change>) {
    let (sender, told) = mpsc::channel();
    let listener = Arc::new(move |change| sender.send(change).expect("test is listening"));
    (state.with_change_listener(listener), told)
}

impl Scene {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("tempdir");
        let config = directory.path().join("config.toml");
        std::fs::write(&config, "fetch = \"\"\n").expect("config");
        let state =
            AppState::open_with_paths(config, directory.path().join("workpot.db")).expect("state");
        let (state, told) = listen(state);
        Self {
            directory,
            state,
            told,
        }
    }

    /// A clone of a bare repo, on `main` with one commit and in step with `origin`.
    fn clone(&self, name: &str) -> PathBuf {
        let root = self.root();
        let origin = make_bare(&root, &format!("{name}-origin"));
        let repo = root.join("code").join(name);
        std::fs::create_dir_all(root.join("code")).expect("mkdir");
        let (origin, target) = (origin.display().to_string(), repo.display().to_string());
        git_in(&root, &["clone", "-q", &origin, &target]);
        repo
    }

    fn root(&self) -> PathBuf {
        self.directory.path().canonicalize().expect("canonical")
    }

    /// Everything since the last call, with the folder name of the repo.
    fn told(&self) -> Vec<(RepoChange, String)> {
        repo_changes(&self.told)
    }

    fn sync(&self) {
        self.state.run_local_catalog_sync().expect("sync");
    }
}

fn repo_changes(told: &Receiver<Change>) -> Vec<(RepoChange, String)> {
    told.try_iter()
        .filter_map(|change| match change {
            Change::Repo { path, change } => Some((
                change,
                path.file_name().expect("name").display().to_string(),
            )),
            Change::Config => None,
            Change::Catalog => panic!("nobody replaced the catalog"),
            Change::ConfigInvalid => panic!("nobody broke the configuration"),
        })
        .collect()
}

fn only(repo: &str, changes: &[RepoChange]) -> Vec<(RepoChange, String)> {
    changes.iter().map(|c| (*c, repo.to_string())).collect()
}

fn key(path: &Path) -> &str {
    path.to_str().expect("utf8")
}

#[test]
fn sync_tells_only_what_differs_from_the_last_one() {
    let scene = Scene::new();
    let repo = scene.clone("sample");
    scene
        .state
        .roots_add(&scene.root().join("code"))
        .expect("root");
    assert_eq!(
        scene.told(),
        only("sample", &[Added, Record, Worktrees, Branches])
    );

    scene.sync();
    assert_eq!(scene.told(), [], "same state");

    std::fs::write(repo.join("new.txt"), "x").expect("write");
    git_in(&repo, &["add", "."]);
    scene.sync();
    assert_eq!(scene.told(), only("sample", &[Record]), "dirty");

    git_in(&repo, &["commit", "-qm", "more"]);
    scene.sync();
    assert_eq!(scene.told(), only("sample", &[Record, Branches]), "commit");

    git_in(&repo, &["branch", "topic"]);
    scene.sync();
    assert_eq!(scene.told(), only("sample", &[Branches]), "new branch");

    git_in(&repo, &["switch", "-q", "topic"]);
    scene.sync();
    assert_eq!(scene.told(), only("sample", &[Record, Worktrees]), "switch");

    git_in(&repo, &["branch", "-qD", "main"]);
    scene.sync();
    assert_eq!(scene.told(), only("sample", &[Branches]), "branch deleted");

    git_in(&repo, &["update-ref", "-d", "refs/remotes/origin/main"]);
    scene.sync();
    assert_eq!(scene.told(), only("sample", &[Branches]), "gone at origin");

    scene.sync();
    assert_eq!(scene.told(), [], "same state again");
}

/// Git lists the same worktrees for a repo and for its linked worktrees.
#[test]
fn linked_worktrees_in_the_catalog_do_not_change_on_every_sync() {
    let scene = Scene::new();
    let repo = scene.clone("sample");
    let linked = scene.root().join("code/linked");
    git_in(&repo, &["worktree", "add", "-qb", "topic", key(&linked)]);
    scene
        .state
        .roots_add(&scene.root().join("code"))
        .expect("root");
    assert_eq!(scene.state.list_repos().expect("list").len(), 2);
    scene.told();

    scene.sync();
    assert_eq!(scene.told(), []);
    for path in [&repo, &linked] {
        scene
            .state
            .refresh_and_persist_git_state(path)
            .expect("refresh");
        scene
            .state
            .checkout_repo_branch(path, if *path == repo { "main" } else { "topic" })
            .expect("already there");
    }
    assert_eq!(scene.told(), [], "refreshed one by one");

    git_in(&linked, &["switch", "-qc", "other"]);
    scene.sync();
    let told = scene.told();
    assert_eq!(
        told.iter()
            .filter(|(change, _)| *change == Worktrees)
            .count(),
        1,
        "one of the two has the row: {told:?}"
    );
    assert!(told.contains(&(Record, "linked".to_string())), "{told:?}");

    git_in(&repo, &["worktree", "remove", key(&linked)]);
    scene.sync();
    let told = scene.told();
    assert!(told.contains(&(Removed, "linked".to_string())), "{told:?}");
    scene.sync();
    assert_eq!(scene.told(), []);
}

#[test]
fn worktree_that_moves_to_another_repo_is_told_for_both() {
    let scene = Scene::new();
    let (first, second) = (scene.clone("first"), scene.clone("second"));
    let shared = scene.root().join("shared");
    git_in(&first, &["worktree", "add", "-qb", "topic", key(&shared)]);
    for repo in [&first, &second] {
        scene.state.register_manual(repo).expect("register");
    }
    scene.sync();
    scene.told();

    for (from, to) in [(&first, &second), (&second, &first)] {
        git_in(from, &["worktree", "remove", key(&shared)]);
        git_in(from, &["branch", "-qD", "topic"]);
        git_in(to, &["worktree", "add", "-qb", "topic", key(&shared)]);
        scene.sync();

        let told = scene.told();
        for repo in ["first", "second"] {
            assert!(told.contains(&(Worktrees, repo.to_string())), "{told:?}");
        }
        scene.sync();
        assert_eq!(scene.told(), [], "settled after one sync");
    }
}

#[test]
fn what_the_user_sets_is_told_once() {
    let scene = Scene::new();
    let repo = scene.clone("sample");
    let state = &scene.state;
    state.register_manual(&repo).expect("register");
    scene.sync();
    scene.told();
    let path = key(&repo);

    type Action<'a> = (&'a str, RepoChange, &'a dyn Fn() -> Result<()>);
    let actions: [Action<'_>; 11] = [
        ("pin", Record, &|| state.set_pin(path, true)),
        ("order", Record, &|| state.set_pin_order(&[(path, 7)])),
        ("unpin", Record, &|| state.set_pin(path, false)),
        ("alias", Record, &|| state.set_alias(path, Some("a"))),
        ("notes", Record, &|| state.set_notes(path, Some("n"))),
        ("add tag", Record, &|| state.add_tag(path, "x")),
        ("tags", Record, &|| state.set_tags(path, &["x", "y"])),
        ("fewer tags", Record, &|| state.set_tags(path, &["Y"])),
        ("remove tag", Record, &|| state.remove_tag(path, "y")),
        ("hide", Branches, &|| {
            state.set_branch_hidden(path, "main", true)
        }),
        ("show", Branches, &|| {
            state.set_branch_hidden(path, "main", false)
        }),
    ];
    for (name, change, action) in actions {
        action().expect(name);
        assert_eq!(scene.told(), only("sample", &[change]), "{name}");
        action().expect(name);
        assert_eq!(scene.told(), [], "{name} again");
    }

    state.touch_last_opened_at(&repo).expect("opened");
    assert_eq!(scene.told(), only("sample", &[Record]), "opened");
}

#[test]
fn repo_that_leaves_is_told_once_whatever_removes_it() {
    let scene = Scene::new();
    let code = scene.root().join("code");
    let names = ["removed", "deleted", "pruned"];
    for name in names {
        let repo = scene.clone(name);
        std::fs::write(repo.join("file"), name).expect("write");
    }
    scene.state.roots_add(&code).expect("root");
    for name in names {
        let path = code.join(name);
        scene.state.add_tag(key(&path), "tag").expect("tag");
        scene
            .state
            .set_branch_hidden(key(&path), "main", true)
            .expect("hide");
    }
    scene.told();

    scene
        .state
        .remove_repo(&code.join("removed"))
        .expect("remove");
    assert_eq!(scene.told(), only("removed", &[Removed]));

    std::fs::remove_dir_all(code.join("deleted")).expect("delete");
    scene.sync();
    assert_eq!(scene.told(), only("deleted", &[Removed]));

    scene.state.roots_remove(&code, false).expect("remove root");
    assert_eq!(scene.told(), only("pruned", &[Removed]));
}

#[test]
fn batch_refresh_tells_what_differs() {
    let scene = Scene::new();
    let (repo, gone) = (scene.clone("sample"), scene.clone("gone"));
    for path in [&repo, &gone] {
        scene.state.register_manual(path).expect("register");
    }
    scene.sync();
    scene.told();

    scene.state.refresh_all_git_state().expect("refresh");
    assert_eq!(scene.told(), []);

    std::fs::write(repo.join("new.txt"), "x").expect("write");
    git_in(&repo, &["add", "."]);
    std::fs::remove_dir_all(&gone).expect("delete");
    scene.state.refresh_all_git_state().expect("refresh");
    let mut told = scene.told();
    told.sort_by(|a, b| a.1.cmp(&b.1));
    let expected = [
        (Removed, "gone".to_string()),
        (Record, "sample".to_string()),
    ];
    assert_eq!(told, expected);
}

#[test]
fn conversion_is_a_repo_that_leaves_and_one_that_comes() {
    let scene = Scene::new();
    let repo = scene.clone("sample");
    scene.state.register_manual(&repo).expect("register");
    scene.told();

    scene
        .state
        .convert_repo(&repo, ConvertTarget::Bare, true)
        .expect("preview");
    assert_eq!(scene.told(), []);

    scene
        .state
        .convert_repo(&repo, ConvertTarget::Bare, false)
        .expect("convert");

    let mut told = scene.told();
    told.sort_by_key(|(change, _)| *change == Added);
    let new = &scene.state.list_repos().expect("list")[0].path;
    let new_name = new.file_name().expect("name").display().to_string();
    assert_eq!(told, [(Removed, "sample".to_string()), (Added, new_name)]);
}

#[test]
fn clones_and_pruned_upstreams_are_told() {
    let env = clone_env(&["api", "web"]);
    let api = Arc::clone(&env.api);
    let (state, told) = listen(env.ctx);
    let env = common::CloneEnv { ctx: state, ..env };

    env.ctx.clone_remote("api").expect("clone");
    let changes = repo_changes(&told);
    assert_eq!(changes, only("api", &[Added]));

    set_policy(&env, ClonePolicy::Manual, true);
    api.missing
        .lock()
        .expect("missing")
        .insert("acme/platform/api".into());
    api.set_listing(Ok(listing_for(&["web"], &env.bares[1..])));
    env.ctx.run_remote_catalog_sync(true).expect("sync");
    assert_eq!(repo_changes(&told), only("api", &[Removed]));
}

#[test]
fn only_what_is_committed_is_told() {
    let scene = Scene::new();
    let repo = scene.clone("sample");
    scene.state.register_manual(&repo).expect("register");
    scene.told();
    let db = scene.state.db();
    let rename = "UPDATE locations SET alias = 'new'";

    let rolled_back = db.with_write(|conn| {
        let tx = conn.unchecked_transaction()?;
        tx.execute(rename, [])?;
        Err::<(), _>(WorkpotError::InvalidInput("stop".into()))
    });
    assert!(rolled_back.is_err());
    assert_eq!(scene.told(), [], "rolled back");

    let half_done = db.with_write(|conn| {
        conn.execute(rename, [])?;
        Err::<(), _>(WorkpotError::InvalidInput("stop".into()))
    });
    assert!(half_done.is_err());
    assert_eq!(scene.told(), only("sample", &[Record]), "committed before");
}

#[test]
fn only_the_difference_counts_and_not_the_way_there() {
    let scene = Scene::new();
    let repo = scene.clone("sample");
    scene.state.register_manual(&repo).expect("register");
    scene.told();
    let told_after = |sql: &str| {
        scene
            .state
            .db()
            .with_write(|conn| Ok(conn.execute_batch(sql)?))
            .expect(sql);
        scene.told()
    };
    let insert = |name: &str, excluded: u8| {
        format!(
            "INSERT INTO locations (path, name, registered_at, excluded)
             VALUES ('/x/{name}', '{name}', 0, {excluded});"
        )
    };

    assert_eq!(
        told_after(&format!(
            "{} DELETE FROM locations WHERE path = '/x/a'",
            insert("a", 0)
        )),
        []
    );
    assert_eq!(told_after(&insert("b", 0)), only("b", &[Added]));
    let replaced = format!(
        "DELETE FROM locations WHERE path = '/x/b'; {}",
        insert("b", 0)
    );
    assert_eq!(told_after(&replaced), only("b", &[Record]));

    let hide = "UPDATE locations SET excluded = 1 WHERE path = '/x/b'";
    assert_eq!(told_after(hide), only("b", &[Removed]));
    assert_eq!(
        told_after("UPDATE locations SET alias = 'x' WHERE path = '/x/b'"),
        []
    );
    let show = "UPDATE locations SET excluded = 0 WHERE path = '/x/b'";
    assert_eq!(told_after(show), only("b", &[Added]));
    assert_eq!(told_after(&insert("hidden", 1)), []);
    assert_eq!(
        told_after("DELETE FROM locations WHERE path = '/x/hidden'"),
        []
    );
    assert_eq!(
        told_after(
            "INSERT INTO projects (id, root_remote_normalized, created_at) VALUES ('p', 'r', 0);
             UPDATE locations SET git_refreshed_at = 9, project_id = 'p'"
        ),
        []
    );
}

#[test]
fn listener_is_called_without_a_lock_and_sees_the_new_state() {
    let directory = tempfile::tempdir().expect("tempdir");
    let config = directory.path().join("config.toml");
    std::fs::write(&config, "").expect("config");
    let state = AppState::open_with_paths(config, directory.path().join("workpot.db"));
    let shared: Arc<Mutex<Option<Arc<AppState>>>> = Arc::default();
    let (sender, seen) = mpsc::channel();
    let in_listener = Arc::clone(&shared);
    let state = state
        .expect("state")
        .with_change_listener(Arc::new(move |_| {
            let state = in_listener.lock().expect("lock").clone().expect("shared");
            let (answer, answered) = mpsc::channel();
            // On another thread, so that a held lock shows as silence and not as a deadlock.
            thread::spawn(move || {
                let count = state.list_repos().expect("read").len();
                let excludes = state.config_mut().expect("config").excludes.len();
                state.db().with_write(|_| Ok(())).expect("write");
                // Nobody listens any more after a timeout, which fails the test.
                answer.send((count, excludes)).ok();
            });
            // Before the listener returns, which is when a lock would be released.
            sender.send(answered.recv_timeout(HANG).ok()).expect("send");
        }));
    let state = Arc::new(state);
    *shared.lock().expect("lock") = Some(Arc::clone(&state));
    let repo = directory.path().join("sample");
    git_in(directory.path(), &["init", "-q", "sample"]);

    state.register_manual(&repo).expect("register");
    assert_eq!(seen.recv().expect("told"), Some((1, 0)));
    state.remove_repo(&repo).expect("remove");
    assert_eq!(seen.recv().expect("told"), Some((0, 2)));
    *shared.lock().expect("lock") = None;
}

#[test]
fn changes_are_told_in_the_order_of_the_commits() {
    const THREADS: usize = 4;
    const WRITES: usize = 200;
    let directory = tempfile::tempdir().expect("tempdir");
    let (config, database) = (
        directory.path().join("c.toml"),
        directory.path().join("w.db"),
    );
    let (sender, told) = mpsc::channel();
    let state = AppState::open_with_paths(config, database)
        .expect("state")
        .with_change_listener(Arc::new(move |change| {
            // Gives others the time to overtake, if they can.
            if matches!(change, Change::Repo { change: Added, .. }) {
                thread::sleep(Duration::from_micros(200));
            }
            sender.send(change).expect("test is listening");
        }));
    // Every write changes something: the repo comes and goes.
    let toggle = |conn: &rusqlite::Connection| {
        if conn.execute("DELETE FROM locations", [])? == 0 {
            conn.execute(
                "INSERT INTO locations (path, name, registered_at) VALUES ('/x/a', 'a', 0)",
                [],
            )?;
        }
        Ok(())
    };

    thread::scope(|scope| {
        for _ in 0..THREADS {
            scope.spawn(|| (0..WRITES).for_each(|_| state.db().with_write(toggle).expect("write")));
        }
    });

    let told = repo_changes(&told);
    assert_eq!(told.len(), THREADS * WRITES);
    for (index, (change, _)) in told.iter().enumerate() {
        let expected = if index % 2 == 0 { Added } else { Removed };
        assert_eq!(*change, expected, "at {index}");
    }
}

/// Without knowing what has changed, everything may have.
#[test]
fn what_cannot_be_told_in_detail_is_told_as_the_whole_catalog() {
    let mut scene = Scene::new();
    let db = scene.state.db();
    db.with_write(|conn| Ok(conn.execute_batch("DROP TABLE temp.catalog_changes")?))
        .expect("write");
    assert_eq!(scene.told.try_iter().collect::<Vec<_>>(), [Change::Catalog]);

    // SQLite cannot be deleted there, so the reset fails.
    let undeletable = scene.root().join("workpot.db-shm");
    std::fs::remove_file(&undeletable).expect("remove");
    std::fs::create_dir(&undeletable).expect("mkdir");
    scene.state.reset_database().expect_err("cannot delete");
    assert_eq!(scene.told.try_iter().collect::<Vec<_>>(), [Change::Catalog]);
}

#[test]
fn reset_says_that_everything_may_have_changed_and_goes_on_telling() {
    let mut scene = Scene::new();
    let repo = scene.clone("sample");
    scene.state.register_manual(&repo).expect("register");
    scene.told();

    scene.state.reset_database().expect("reset");
    assert_eq!(scene.told.try_iter().collect::<Vec<_>>(), [Change::Catalog]);

    scene.state.register_manual(&repo).expect("register again");
    assert_eq!(scene.told(), only("sample", &[Added]));
}
