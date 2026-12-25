#![allow(clippy::disallowed_methods)]

//! What happens while a sync runs.

mod common;
#[path = "../../workpot-core/tests/common/mod.rs"]
mod core_common;

use common::{HANG, Service, Workspace, git_repo};
use core_common::{FakeRemoteApi, gitlab_source, listing_for, make_bare, remote_info};
use serde_json::json;
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Once};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::services::catalog_status::SyncResult;
use workpot_core::services::remote_clone::CloneOutcome;
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_service::protocol::{Status, error_code};
use workpot_service::{Client, ClientError, Limits};

/// Long enough to see that something waits. A wrong answer here cannot fail a correct service.
const A_WHILE: Duration = Duration::from_millis(100);

/// Every sync takes at least twice this, which leaves time to join it.
fn slow_down_syncs() {
    static ONCE: Once = Once::new();
    // SAFETY: every test calls this first, so nothing else runs in this process yet.
    ONCE.call_once(|| unsafe {
        std::env::set_var("WORKPOT_TEST_LOCAL_CATALOG_SYNC_DELAY_MS", "500");
    });
}

/// A watch root with the repo `sample`. The fetch of a sync waits until [`Self::release`].
struct Scene {
    /// `None` once stopped, which `Drop` does after it has opened the gate.
    service: Option<Service>,
    workspace: Workspace,
    api: Arc<FakeRemoteApi>,
}

impl Scene {
    fn new() -> Self {
        slow_down_syncs();
        let workspace = Workspace::new();
        git_repo(&workspace.path("code/sample"));
        let script = workspace.path("fetch.sh");
        fs::write(
            &script,
            "touch \"$1/fetching\"\nwhile [ ! -e \"$1/open\" ]; do sleep 0.02; done\n",
        )
        .expect("script");
        fs::write(
            workspace.path("config.toml"),
            format!(
                "watch_roots = [\"{}\"]\nexcludes = [\"**/old/**\"]\n\
                 fetch = \"/bin/sh {} {} {{path}}\"\n",
                workspace.path("code").display(),
                script.display(),
                workspace.directory.path().display(),
            ),
        )
        .expect("config");
        let api = Arc::new(FakeRemoteApi::new(vec![Ok(Vec::new())]));
        let state = workspace.open_state().with_remote_api(api.clone());
        let service = Some(workspace.serve(state, Limits::default()));
        Self {
            service,
            workspace,
            api,
        }
    }

    fn client(&self) -> Client {
        self.service.as_ref().expect("running").client()
    }

    fn root(&self) -> PathBuf {
        self.workspace.path("code")
    }

    /// Clones `web`, whose repo then disappears from its host. Opens the gate, and closes it again.
    fn add_clone_of_a_deleted_repo(&self) -> PathBuf {
        self.release();
        let upstream = self.workspace.path("upstream");
        fs::create_dir(&upstream).expect("mkdir");
        let bares = ["api", "web"].map(|name| make_bare(&upstream, name));
        self.api
            .set_listing(Ok(listing_for(&["api", "web"], &bares)));
        let source = gitlab_source("acme", "acme/platform", &self.workspace.path("clones"));
        let mut client = self.client();
        client.add_remote(&source).expect("add");
        client.sync_remote().expect("index");
        let clone = client.clone_repo("web").expect("clone").local_path;
        self.api.set_listing(Ok(listing_for(&["api"], &bares)));
        let missing = "acme/platform/web".to_string();
        self.api.missing.lock().expect("missing").insert(missing);
        fs::remove_file(self.workspace.path("open")).expect("close the gate");
        clone
    }

    /// Call the service on a thread and a connection of its own.
    fn start<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Client) -> Result<T, ClientError> + Send + 'static,
    ) -> Call<T> {
        let mut client = self.client();
        let (done, result) = mpsc::channel();
        thread::spawn(move || {
            if done.send(call(&mut client)).is_err() {
                eprintln!("the test ended before this call");
            }
        });
        Call(result)
    }

    /// Start `sync` and wait until it is busy with a fetch.
    fn start_held_sync<T: Send + 'static>(
        &self,
        sync: impl FnOnce(&mut Client) -> Result<T, ClientError> + Send + 'static,
    ) -> Call<T> {
        let call = self.start(sync);
        let deadline = Instant::now() + HANG;
        while !self.workspace.path("fetching").exists() {
            assert!(Instant::now() < deadline, "the sync does not fetch");
            thread::sleep(Duration::from_millis(5));
        }
        call
    }

    /// Let the held sync and all later ones pass.
    fn release(&self) {
        fs::write(self.workspace.path("open"), "").expect("open the gate");
    }

    /// Finished local syncs, from the catalog itself.
    fn sync_runs(&self) -> i64 {
        self.workspace
            .open_state()
            .db()
            .with_read(|conn| {
                Ok(
                    conn.query_row("SELECT COUNT(*) FROM local_catalog_sync_runs", [], |row| {
                        row.get(0)
                    })?,
                )
            })
            .expect("runs")
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.release();
        drop(self.service.take());
    }
}

struct Call<T>(Receiver<Result<T, ClientError>>);

impl<T: std::fmt::Debug> Call<T> {
    fn outcome(self) -> Result<T, ClientError> {
        self.0.recv_timeout(HANG).expect("no answer: deadlock?")
    }

    fn finish(self) -> T {
        self.outcome().expect("success")
    }

    fn assert_waits(&self) {
        match self.0.recv_timeout(A_WHILE) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("did not wait: {other:?}"),
        }
    }
}

fn repo_names(client: &mut Client) -> Vec<String> {
    let name = |path: &Path| path.file_name().expect("name").display().to_string();
    let repos = client.list_repos().expect("list");
    repos.iter().map(|repo| name(&repo.path)).collect()
}

#[test]
fn full_syncs_at_the_same_time_are_one_run_with_one_summary() {
    let scene = Scene::new();
    let source = gitlab_source("acme", "acme/platform", &scene.workspace.path("clones"));
    scene.client().add_remote(&source).expect("add");

    let first = scene.start_held_sync(Client::sync_full);
    let second = scene.start(Client::sync_full);
    second.assert_waits();
    scene.release();

    let (first, second) = (first.finish(), second.finish());
    assert_eq!(first, second);
    assert_eq!((first.local.added, first.remote.sources), (1, 1));
    assert_eq!(scene.api.calls(), 1);
    assert_eq!(scene.sync_runs(), 1);
}

#[test]
fn sync_that_prunes_waits_for_one_that_does_not_and_then_runs_itself() {
    let scene = Scene::new();
    let clone = scene.add_clone_of_a_deleted_repo();
    let plain = scene.start_held_sync(Client::sync_full);
    let pruning = scene.start(Client::sync_full_and_prune);
    pruning.assert_waits();
    assert!(clone.join(".git").is_dir());

    scene.release();

    let plain = plain.finish().remote;
    assert_eq!((plain.pruned, plain.prune_local), (0, None));
    let report = pruning.finish().remote.prune_local.expect("asked for");
    assert_eq!(report.deleted, [clone.display().to_string()]);
    assert!(!clone.exists());
}

#[test]
fn sync_that_does_not_prune_never_joins_one_that_does() {
    let scene = Scene::new();
    let first = scene.add_clone_of_a_deleted_repo();
    let pruning = scene.start_held_sync(Client::sync_full_and_prune);
    assert!(!first.exists(), "pruned before the fetch");
    let plain = scene.start(Client::sync_full);
    plain.assert_waits();

    scene.release();

    assert_eq!(pruning.finish().remote.pruned, 1);
    let plain = plain.finish().remote;
    assert_eq!((plain.pruned, plain.prune_local), (0, None));
}

/// Ctrl-C while another sync runs. A sync that deletes nothing goes on in that case.
#[test]
fn waiting_sync_prunes_nothing_after_its_client_has_gone() {
    let scene = Scene::new();
    let clone = scene.add_clone_of_a_deleted_repo();
    let running = scene.start_held_sync(Client::sync_full);
    let mut pruning = scene.service.as_ref().expect("running").raw();
    pruning.send(&request("sync.full", json!({"prune_local": true})));
    thread::sleep(A_WHILE);
    drop(pruning);

    scene.release();
    running.finish();
    // Waits for whatever has the turn.
    scene.start(Client::sync_local).finish();

    assert!(clone.join(".git").is_dir());
    assert_eq!(scene.sync_runs(), 2, "the held one and the last one");
}

#[test]
fn prune_local_is_off_unless_it_is_true() {
    let scene = Scene::new();
    let clone = scene.add_clone_of_a_deleted_repo();
    scene.release();
    let mut raw = scene.service.as_ref().expect("running").raw();
    for method in ["sync.remote", "sync.full"] {
        for params in [
            json!({}),
            json!({"prune_local": false}),
            json!({"prune": true}),
        ] {
            let answer = raw.ask(&request(method, params.clone()));
            let result = &answer["result"];
            let remote = if method == "sync.full" {
                &result["remote"]
            } else {
                result
            };
            assert_eq!(remote["pruned"], 0, "{method} {params}: {answer}");
            assert_eq!(remote.get("prune_local"), None, "{answer}");
        }
        for params in [json!({"prune_local": "yes"}), json!({"prune_local": null})] {
            let answer = raw.ask(&request(method, params));
            assert_eq!(answer["error"]["code"], error_code::INVALID_PARAMS);
        }
    }
    raw.ask(&request("sync.local", json!({"prune_local": true})));
    assert!(clone.join(".git").is_dir());

    let answer = raw.ask(&request("sync.remote", json!({"prune_local": true})));
    assert_eq!(
        answer["result"]["prune_local"],
        json!({"deleted": [clone], "missing": [], "kept": []})
    );
    assert!(!clone.exists());
}

#[test]
fn listing_and_a_config_write_finish_while_a_sync_runs() {
    let scene = Scene::new();
    let sync = scene.start_held_sync(Client::sync_full);

    let names = scene.start(|client| {
        client.remove_exclude("**/old/**")?;
        Ok(repo_names(client))
    });
    assert_eq!(names.finish(), ["sample"]);
    sync.assert_waits();
    scene.release();
    sync.finish();

    let nothing: [&str; 0] = [];
    assert_eq!(scene.client().list_excludes().expect("excludes"), nothing);
    let reopened = scene.workspace.open_state();
    assert_eq!(reopened.excludes_list().expect("excludes"), nothing);
}

#[test]
fn status_names_the_running_sync_and_does_not_wait_for_it() {
    let scene = Scene::new();
    let status = |scene: &Scene| scene.start(|client| client.status(HANG)).finish();
    let scope = |status: &Status| status.sync.running.as_ref().map(|run| run.scope.clone());
    assert_eq!(scope(&status(&scene)), None);

    let sync = scene.start_held_sync(Client::sync_full);
    let during = status(&scene);
    sync.assert_waits();
    scene.release();
    sync.finish();

    assert_eq!(scope(&during).as_deref(), Some("full"));
    assert_eq!(during.sync.last_local, None, "has not ended yet");
    let after = status(&scene);
    assert_eq!(scope(&after), None);
    let last = after.sync.last_local.expect("the sync");
    assert_eq!((last.status, last.error), (SyncResult::Ok, None));
    assert_eq!(after.catalog.repos, 1);
}

#[test]
fn adding_a_root_counts_as_a_local_sync() {
    let scene = Scene::new();
    let more = scene.workspace.path("more");
    git_repo(&more.join("other"));

    let add_root = scene.start_held_sync(move |client| client.add_root(&more));
    let status = scene.start(|client| client.status(HANG)).finish();
    scene.release();
    add_root.finish();

    let running = status.sync.running.expect("a running sync");
    assert_eq!(running.scope, "local");
    assert!(running.started_at > 0);
}

#[test]
fn sync_of_another_scope_waits_and_then_runs() {
    let scene = Scene::new();
    let full = scene.start_held_sync(Client::sync_full);
    let local = scene.start(Client::sync_local);
    local.assert_waits();

    scene.release();

    assert_eq!(full.finish().local.added, 1);
    assert_eq!(local.finish().added, 0, "a run of its own");
    assert_eq!(scene.sync_runs(), 2);
}

#[test]
fn sync_after_a_config_change_covers_the_change() {
    let scene = Scene::new();
    let before = scene.start_held_sync(Client::sync_full);
    let source = gitlab_source("acme", "acme/platform", &scene.workspace.path("clones"));
    scene.start(move |c| c.add_remote(&source)).finish();
    let after = scene.start(Client::sync_full);
    after.assert_waits();

    scene.release();

    assert_eq!(before.finish().remote.sources, 0);
    assert_eq!(after.finish().remote.sources, 1);
}

#[test]
fn root_removed_during_a_sync_stays_removed() {
    let scene = Scene::new();
    let sync = scene.start_held_sync(Client::sync_full);

    let root = scene.root();
    scene.start(move |c| c.remove_root(&root, false)).finish();
    scene.release();
    sync.finish();

    assert_eq!(repo_names(&mut scene.client()), [""; 0]);
    let reopened = scene.workspace.open_state();
    assert!(reopened.roots_list().expect("roots").is_empty());
}

#[test]
fn work_that_must_not_run_beside_a_sync_waits_for_it() {
    let scene = Scene::new();
    fs::create_dir(scene.workspace.path("more")).expect("mkdir");
    let sync = scene.start_held_sync(Client::sync_local);

    let more = scene.workspace.path("more");
    let add_root = scene.start(move |c| c.add_root(&more));
    let sample = scene.root().join("sample");
    let convert = scene.start(move |c| c.convert_repo(&sample, ConvertTarget::Bare, false));
    add_root.assert_waits();
    convert.assert_waits();
    // It would also wait for the fetch of a scan of its own, but after adding the root.
    let roots = scene.start(Client::list_roots).finish();
    assert_eq!(roots, [scene.root()]);
    scene.release();

    sync.finish();
    add_root.finish();
    // Refused, because the repo has no remote; only the order matters here.
    match convert.outcome() {
        Err(ClientError::Service(e)) => assert_eq!(e.code, error_code::CONVERSION_PREFLIGHT),
        other => panic!("{other:?}"),
    }
}

#[test]
fn db_reset_waits_for_a_sync_and_listing_goes_on_meanwhile() {
    let scene = Scene::new();
    let sync = scene.start_held_sync(Client::sync_full);

    let reset = scene.start(Client::reset_database);
    reset.assert_waits();
    let names = scene.start(|client| Ok(repo_names(client)));
    assert_eq!(names.finish(), ["sample"]);
    scene.release();

    assert_eq!(sync.finish().local.added, 1);
    reset.finish();
    assert_eq!(repo_names(&mut scene.client()), [""; 0]);
    assert_eq!(scene.sync_runs(), 0, "a new catalog");
}

#[test]
fn stopping_refuses_a_waiting_sync_and_finishes_the_running_one() {
    let scene = Scene::new();
    let running = scene.start_held_sync(Client::sync_full);
    let waiting = scene.start(Client::sync_local);
    waiting.assert_waits();

    let stop = json!({"protocol": 1, "id": 1, "method": "service.shutdown"});
    let mut raw = scene.service.as_ref().expect("running").raw();
    assert_eq!(raw.ask(&stop.to_string())["result"], json!({}));

    match waiting.outcome() {
        Err(ClientError::Service(e)) => assert_eq!(e.code, error_code::STOPPING),
        other => panic!("{other:?}"),
    }
    scene.release();
    assert_eq!(running.finish().local.added, 1);
}

/// A clone that hangs, because its host accepts the connection and never answers.
struct HeldClone {
    call: Call<CloneOutcome>,
    host: (TcpListener, TcpStream),
}

impl HeldClone {
    fn start(scene: &Scene) -> Self {
        scene.release();
        let host = TcpListener::bind("127.0.0.1:0").expect("listen");
        let url = format!("http://{}/api.git", host.local_addr().expect("address"));
        let repos = ["api", "web"].map(|name| remote_info(&format!("acme/platform/{name}"), &url));
        scene.api.set_listing(Ok(repos.to_vec()));
        let source = gitlab_source("acme", "acme/platform", &scene.workspace.path("clones"));
        scene.client().add_remote(&source).expect("add");
        scene.client().sync_full().expect("sync");

        let call = scene.start(|c| c.clone_repo("api"));
        host.set_nonblocking(true).expect("nonblocking");
        let deadline = Instant::now() + HANG;
        let connection = loop {
            match host.accept() {
                Ok((connection, _)) => break connection,
                Err(e) if Instant::now() > deadline => panic!("git does not connect: {e}"),
                Err(_) => thread::sleep(Duration::from_millis(5)),
            }
        };
        Self {
            call,
            host: (host, connection),
        }
    }

    fn fail(self) {
        drop(self.host);
        self.call.outcome().expect_err("the host is gone");
    }
}

fn request(method: &str, params: serde_json::Value) -> String {
    json!({"protocol": 1, "id": 1, "method": method, "params": params}).to_string()
}

#[test]
fn queued_work_that_its_client_gave_up_on_does_not_happen() {
    let scene = Scene::new();
    let sync = scene.start_held_sync(Client::sync_full);
    scene.client().add_tag("sample", "work").expect("tag");
    let (unwanted, wanted) = (scene.workspace.path("a"), scene.workspace.path("b"));
    fs::create_dir(&unwanted).expect("mkdir");
    fs::create_dir(&wanted).expect("mkdir");
    let service = scene.service.as_ref().expect("running");
    let (mut reset, mut add_root) = (service.raw(), service.raw());
    reset.send(&request("db.reset", json!({})));
    add_root.send(&request("roots.add", json!({"path": unwanted})));
    thread::sleep(A_WHILE);
    drop((reset, add_root));

    scene.release();
    sync.finish();
    // Waits for whatever has the turn.
    let last = wanted.clone();
    scene.start(move |c| c.add_root(&last)).finish();

    let tags = scene.client().list_tags("sample").expect("tags");
    assert_eq!(tags, ["work"]);
    assert_eq!(scene.client().list_roots().expect("roots").len(), 2);
}

#[test]
fn others_work_on_while_a_reset_waits_for_a_clone() {
    let scene = Scene::new();
    let clone = HeldClone::start(&scene);

    let reset = scene.start(Client::reset_database);
    reset.assert_waits();
    let names = scene.start(|client| {
        client.remove_exclude("**/old/**")?;
        Ok(repo_names(client))
    });
    assert_eq!(names.finish(), ["sample"]);
    // Held back for moments only: one after the other would take over 5 seconds otherwise.
    let start = Instant::now();
    for _ in 0..20 {
        scene.client().list_repos().expect("list");
        thread::sleep(Duration::from_millis(20));
    }
    assert!(start.elapsed() < Duration::from_secs(3), "held back");
    clone.call.assert_waits();

    clone.fail();
    reset.finish();
    assert_eq!(repo_names(&mut scene.client()), [""; 0]);
}

#[test]
fn reset_that_waits_for_a_clone_ends_with_its_client() {
    let scene = Scene::new();
    let clone = HeldClone::start(&scene);
    scene.client().add_tag("sample", "work").expect("tag");
    let mut reset = scene.service.as_ref().expect("running").raw();
    reset.send(&request("db.reset", json!({})));
    thread::sleep(A_WHILE);
    drop(reset);

    // Needs the turn that the reset had.
    scene.start(Client::sync_local).finish();
    clone.fail();

    let tags = scene.client().list_tags("sample").expect("tags");
    assert_eq!(tags, ["work"]);
}

#[test]
fn reset_that_waits_for_a_clone_ends_when_the_service_stops() {
    let scene = Scene::new();
    let clone = HeldClone::start(&scene);
    let reset = scene.start(Client::reset_database);
    reset.assert_waits();

    let client = scene.client();
    let stop = thread::spawn(move || client.shut_down());
    match reset.outcome() {
        Err(ClientError::Service(error)) => assert_eq!(error.code, error_code::STOPPING),
        other => panic!("{other:?}"),
    }
    clone.fail();
    stop.join().expect("stop").expect("stopped");
}

#[test]
fn reset_gets_its_chance_under_a_stream_of_requests() {
    let scene = Scene::new();
    scene.release();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let mut client = scene.client();
                while !done.load(Ordering::Relaxed) {
                    client.list_repos().expect("list");
                }
            });
        }
        thread::sleep(A_WHILE);
        // Ends the stream before it fails, or this would wait for the stream forever.
        let reset = scene.start(Client::reset_database).0.recv_timeout(HANG);
        done.store(true, Ordering::Relaxed);
        reset.expect("no answer: starved?").expect("reset");
    });
}

/// The locks and turns in every order that requests can produce.
#[test]
fn everything_at_once_neither_deadlocks_nor_loses_a_config_write() {
    const ROUNDS: usize = 4;
    let scene = Scene::new();
    scene.release();
    let clones = scene.workspace.path("clones");
    let extra = scene.workspace.path("extra");
    fs::create_dir(&extra).expect("mkdir");
    let sample = scene.root().join("sample");

    let sources: Vec<Call<()>> = (0..ROUNDS)
        .map(|i| {
            let name = format!("source-{i}");
            let source = gitlab_source(&name, "acme/platform", &clones.join(&name));
            scene.start(move |c| c.add_remote(&source))
        })
        .collect();
    let mut others: Vec<Call<()>> = Vec::new();
    for _ in 0..ROUNDS {
        others.push(scene.start(|c| c.sync_full().map(|_| ())));
        others.push(scene.start(|c| c.sync_local().map(|_| ())));
        others.push(scene.start(|c| c.reset_database().map(|_| ())));
        others.push(scene.start(|c| c.list_repos().map(|_| ())));
        others.push(scene.start(|c| c.list_remotes().map(|_| ())));
        let repo = sample.clone();
        others.push(scene.start(move |c| {
            // Whether the catalog has the repo depends on the order; only the locks matter.
            for changed in [c.add_repo(&repo).map(|_| ()), c.remove_repo(&repo)] {
                if let Err(e) = changed {
                    assert!(matches!(e, ClientError::Service(_)), "{e:?}");
                }
            }
            Ok(())
        }));
    }
    let root = extra.clone();
    let add_root = scene.start(move |c| c.add_root(&root));

    for call in sources.into_iter().chain(others) {
        call.finish();
    }
    add_root.finish();

    let in_use = scene.client().config().expect("config");
    let on_disk = scene.workspace.open_state().config_snapshot();
    for config in [in_use, on_disk.expect("config")] {
        assert_eq!(config.remotes.len(), ROUNDS);
        assert!(
            config
                .watch_roots
                .iter()
                .any(|root| root.ends_with("extra"))
        );
    }
}
