//! With a clock and a watcher that the tests control. Nothing here waits for real time to pass.

use super::*;
use crate::client::Client;
use crate::lock::ServiceLock;
use crate::protocol::{Problem, Status};
use crate::server::{Limits, Server};
use crate::shutdown::Shutdown;
use crate::watch::{OnEvents, Watcher};
use notify::event::{CreateKind, Event, EventKind, Flag, ModifyKind};
use notify::{ErrorKind, PathOp, UpdatePathsError};
use notify_debouncer_full::DebouncedEvent;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU32;
use std::time::SystemTime;
use workpot_core::domain::config::{GitProtocol, RemoteSource};
use workpot_core::infra::remote_provider::{RemoteApi, RemoteError, RemoteRepoInfo, Wanted};
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_core::{AppState, RepoRecord, RepoTurn};

pub(crate) const HANG: Duration = Duration::from_secs(20);
const MINUTE: Duration = Duration::from_secs(60);

/// Starts at some time, as the one of a machine that runs for a while.
struct TestClock(Mutex<Duration>);

impl Clock for Arc<TestClock> {
    fn now(&self) -> Duration {
        *self.0.lock().expect("clock")
    }
}

#[derive(Default)]
struct FakeSystem {
    limit: Mutex<Option<usize>>,
    watched: Mutex<BTreeSet<PathBuf>>,
    on_events: Mutex<Option<OnEvents>>,
    has_no_watcher: AtomicBool,
    /// The system has ended all watches.
    is_broken: AtomicBool,
}

struct FakeWatcher(Arc<FakeSystem>);

impl Watcher for FakeWatcher {
    fn update(&mut self, operations: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>> {
        let limit = self.0.limit.lock().expect("limit").unwrap_or(usize::MAX);
        let mut watched = self.0.watched.lock().expect("watched");
        if self.0.is_broken.load(Ordering::SeqCst) {
            watched.clear();
            let source = notify::Error::generic("broken");
            return Err(Box::new(UpdatePathsError::new(source, None, Vec::new())));
        }
        let mut operations = operations.into_iter();
        while let Some(operation) = operations.next() {
            let path = operation.as_path().to_path_buf();
            let is_unwatch = matches!(operation, PathOp::Unwatch(_));
            let kind = if is_unwatch && !watched.remove(&path) {
                ErrorKind::WatchNotFound
            } else if !is_unwatch && watched.len() >= limit {
                ErrorKind::MaxFilesWatch
            } else {
                if !is_unwatch {
                    watched.insert(path);
                }
                continue;
            };
            let source = notify::Error::new(kind);
            let error = UpdatePathsError::new(source, Some(operation), operations.collect());
            return Err(Box::new(error));
        }
        Ok(())
    }
}

impl FakeSystem {
    fn starter(self: &Arc<Self>) -> StartWatcher {
        let system = Arc::clone(self);
        Box::new(move |on_events| {
            if system.has_no_watcher.load(Ordering::SeqCst) {
                return Err(notify::Error::generic("no watcher today"));
            }
            *system.on_events.lock().expect("on_events") = Some(on_events);
            Ok(Box::new(FakeWatcher(Arc::clone(&system))))
        })
    }

    fn watches(&self, path: &Path) -> bool {
        self.watched.lock().expect("watched").contains(path)
    }

    fn deliver(&self, result: Result<Vec<Event>, Vec<notify::Error>>) {
        let events = result.map(|events| {
            let now = Instant::now();
            let debounced = |event| DebouncedEvent { event, time: now };
            events.into_iter().map(debounced).collect()
        });
        let mut on_events = self.on_events.lock().expect("on_events");
        on_events.as_mut().expect("a watcher")(events);
    }

    /// As a real watcher, it tells only of what is watched. That starts a moment after a pin.
    fn changed(&self, path: PathBuf) {
        wait_for("the watch", || {
            path.ancestors().any(|folder| self.watches(folder))
        });
        let kind = EventKind::Modify(ModifyKind::Any);
        self.deliver(Ok(vec![Event::new(kind).add_path(path)]));
    }
}

/// Finds edits of the configuration only when the service wakes up, see [`Env::pass`].
fn slow_look() -> ConfigLook {
    ConfigLook {
        start_watcher: Box::new(|_| Err(notify::Error::generic("no watcher for this"))),
        interval: 2 * HANG,
    }
}

/// A host that never answers. Whoever asks waits until the answer is not wanted any more.
#[derive(Default)]
struct SilentHost {
    calls: AtomicU32,
}

impl RemoteApi for SilentHost {
    fn list_repos(
        &self,
        _: &RemoteSource,
        wanted: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        wait_for("the end of the wait", || !wanted());
        Err(RemoteError::Failed("stopped".into()))
    }

    fn repo_exists(&self, _: &RemoteSource, _: &str, _: Wanted<'_>) -> Result<bool, RemoteError> {
        unreachable!("lists nothing")
    }

    fn cli_git_protocol(&self, _: &RemoteSource) -> Option<GitProtocol> {
        None
    }
}

pub(crate) struct Env {
    directory: tempfile::TempDir,
    clock: Arc<TestClock>,
    system: Arc<FakeSystem>,
    host: Arc<SilentHost>,
    api: Arc<dyn RemoteApi>,
    pub(crate) background: Arc<Background>,
    shutdown: Arc<Shutdown>,
    server: Option<JoinHandle<Result<(), crate::ServiceError>>>,
}

impl Drop for Env {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Env {
    fn new(service_config: &str) -> Self {
        let host = Arc::new(SilentHost::default());
        let mut env = Self::with_api(&format!("[service]\n{service_config}\n"), host.clone());
        env.host = host;
        env
    }

    pub(crate) fn with_api(config: &str, api: Arc<dyn RemoteApi>) -> Self {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        fs::write(directory.path().join("config.toml"), config).expect("config");
        let clock = Arc::new(TestClock(Mutex::new(1000 * MINUTE)));
        let system = Arc::new(FakeSystem::default());
        Self {
            background: Background::new(
                Box::new(Arc::clone(&clock)),
                system.starter(),
                slow_look(),
            ),
            shutdown: Arc::new(Shutdown::new().expect("shutdown")),
            directory,
            clock,
            system,
            host: Arc::default(),
            api,
            server: None,
        }
    }

    fn edit(&self, service_config: &str) {
        let config = format!("watch_roots = []\n[service]\n{service_config}\n");
        fs::write(self.path("config.toml"), config).expect("config");
    }

    fn uses_active_days(&self, active_days: u32) -> bool {
        self.client().config().expect("config").service.active_days == active_days
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    pub(crate) fn open_state(&self) -> AppState {
        AppState::open_with_paths(self.path("config.toml"), self.path("s.db")).expect("state")
    }

    pub(crate) fn start(&mut self) {
        // A process that another test is just starting can still hold the one of the last service.
        let lock = ServiceLock::acquire(&self.path("s.lock")).expect("lock");
        let server = Server::bind_with(
            &self.path("s.sock"),
            self.open_state().with_remote_api(self.api.clone()),
            lock,
            Arc::clone(&self.shutdown),
            Arc::clone(&self.background),
        )
        .expect("bind")
        .with_limits(Limits::default());
        self.server = Some(thread::spawn(move || server.run()));
    }

    pub(crate) fn stop(&mut self) {
        self.shutdown.trigger();
        if let Some(server) = self.server.take() {
            let _joined = server.join();
        }
    }

    pub(crate) fn client(&self) -> Client {
        Client::connect(&self.path("s.sock")).expect("connect")
    }

    /// The clock of a machine that has started this long ago.
    pub(crate) fn set_clock(&self, time: Duration) {
        *self.clock.0.lock().expect("clock") = time;
    }

    /// As if the machine had slept: no timer has run meanwhile.
    pub(crate) fn pass(&self, time: Duration) {
        *self.clock.0.lock().expect("clock") += time;
        self.background.wake();
    }

    fn repo(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        init(&path);
        commit(&path);
        path.canonicalize().expect("canonical path")
    }

    /// Add and pin, and let the service notice.
    fn pin(&self, repo: &Path) {
        let mut client = self.client();
        client.add_repo(repo).expect("add");
        client
            .set_pinned(repo.to_str().expect("utf8"), true)
            .expect("pin");
        self.settle();
        self.pass(Duration::from_secs(1));
    }

    fn record(&self, repo: &Path) -> RepoRecord {
        let repos = self.client().list_repos().expect("list");
        repos
            .into_iter()
            .find(|record| record.path == repo)
            .expect("in the catalog")
    }

    /// Lets up to `within` pass, a second at a time.
    fn wait_for_commit(&self, repo: &Path, commit: &str, within: Duration) {
        let mut left = within;
        wait_for(commit, || {
            let step = left.min(Duration::from_secs(1));
            left -= step;
            self.pass(step);
            self.record(repo).head_commit.as_deref() == Some(commit)
        });
    }

    fn status(&self) -> Status {
        self.client().status(HANG).expect("status")
    }

    fn problems(&self) -> Vec<Problem> {
        self.status().problems
    }

    /// Runs of the full sync so far, each with a local one.
    fn syncs(&self) -> i64 {
        let state = self.open_state();
        let count = state.db().with_read(|conn| {
            let count = "SELECT COUNT(*) FROM local_catalog_sync_runs";
            Ok(conn.query_row(count, [], |row| row.get(0))?)
        });
        count.expect("count")
    }

    /// Once this returns, both threads have acted on all mail from before, at the time from before.
    fn settle(&self) {
        for _ in 0..3 {
            self.background.wake();
            wait_for("idle threads", || {
                self.background.mail.mail().is_none() && self.background.alarm.mail().is_none()
            });
        }
        wait_for("the end of a sync", || self.status().sync.running.is_none());
    }
}

pub(crate) fn wait_for(what: &str, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !is_so() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Not with the `git` command: a process that starts holds the sockets of other tests for a moment,
/// and some of those wait for the end of a connection.
fn init(path: &Path) {
    let mut options = git2::RepositoryInitOptions::new();
    options.initial_head("main");
    git2::Repository::init_opts(path, &options).expect("init");
}

/// Returns the new commit.
fn commit(path: &Path) -> String {
    let repo = git2::Repository::open(path).expect("open");
    let signature = git2::Signature::now("test", "test@example.com").expect("signature");
    let tree = repo.index().and_then(|mut index| index.write_tree());
    let tree = repo.find_tree(tree.expect("tree")).expect("tree");
    let parent = repo.head().and_then(|head| head.peel_to_commit()).ok();
    let parents: Vec<_> = parent.iter().collect();
    repo.commit(
        Some("HEAD"),
        &signature,
        &signature,
        "more",
        &tree,
        &parents,
    )
    .expect("commit")
    .to_string()
}

const NO_SYNC: &str = "full_sync_minutes = 0";

#[test]
fn projects_beyond_the_limit_of_the_system_are_looked_at_regularly() {
    let mut env = Env::new(NO_SYNC);
    // Two folders for each repo: the git directory and its `refs`.
    *env.system.limit.lock().expect("limit") = Some(3);
    let (first, second) = (env.repo("first"), env.repo("second"));
    env.start();
    env.pin(&first);
    wait_for("the first watch", || {
        env.system.watches(&first.join(".git"))
    });
    assert_eq!(env.problems(), []);

    env.pin(&second);

    wait_for("the problem", || !env.problems().is_empty());
    let problems = env.problems();
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].code, "projects_not_watched");
    assert!(problems[0].message.contains("1 of 2"), "{problems:?}");
    assert!(env.system.watches(&first.join(".git/refs")));
    assert!(!env.system.watches(&second.join(".git")), "half watched");

    // Nobody tells of these commits.
    let commits = [&first, &second].map(|repo| commit(repo));
    env.wait_for_commit(&first, &commits[0], 2 * MINUTE);
    env.wait_for_commit(&second, &commits[1], 2 * MINUTE);

    // Another program has let go of its watches.
    *env.system.limit.lock().expect("limit") = None;
    env.pass(11 * MINUTE);
    wait_for("the second watch", || {
        env.system.watches(&second.join(".git"))
    });
    wait_for("the end of the problem", || env.problems().is_empty());
}

#[test]
fn room_that_an_unpinned_project_leaves_is_used() {
    let mut env = Env::new(NO_SYNC);
    *env.system.limit.lock().expect("limit") = Some(2);
    let (first, second) = (env.repo("first"), env.repo("second"));
    env.start();
    env.pin(&first);
    wait_for("the first watch", || {
        env.system.watches(&first.join(".git"))
    });
    env.pin(&second);
    wait_for("the problem", || !env.problems().is_empty());

    let first_name = first.to_str().expect("utf8");
    env.client().set_pinned(first_name, false).expect("unpin");
    env.pass(MINUTE);
    wait_for("the end of the first watch", || {
        !env.system.watches(&first.join(".git"))
    });
    env.pass(MINUTE);
    env.settle();
    env.pass(MINUTE);

    wait_for("the second watch", || {
        env.system.watches(&second.join(".git"))
    });
    wait_for("the end of the problem", || env.problems().is_empty());
}

#[test]
fn without_a_watcher_everything_is_looked_at_regularly() {
    let mut env = Env::new(NO_SYNC);
    env.system.has_no_watcher.store(true, Ordering::SeqCst);
    let repo = env.repo("api");
    env.start();
    env.pin(&repo);

    wait_for("the problem", || !env.problems().is_empty());
    let message = env.problems().remove(0).message;
    assert!(message.contains("no watcher today"), "{message}");
    let new = commit(&repo);
    env.wait_for_commit(&repo, &new, 2 * MINUTE);
}

#[test]
fn watcher_that_breaks_is_replaced_for_all_projects() {
    let mut env = Env::new(NO_SYNC);
    let (first, second) = (env.repo("first"), env.repo("second"));
    env.start();
    env.pin(&first);
    let watches = |repo: &Path| env.system.watches(&repo.join(".git"));
    wait_for("the first watch", || watches(&first));

    env.system.is_broken.store(true, Ordering::SeqCst);
    env.pin(&second);

    wait_for("the problem", || !env.problems().is_empty());
    let message = env.problems().remove(0).message;
    assert!(message.starts_with("2 of 2"), "{message}");

    env.system.is_broken.store(false, Ordering::SeqCst);
    env.pass(11 * MINUTE);
    wait_for("both watches", || watches(&first) && watches(&second));
    wait_for("the end of the problem", || env.problems().is_empty());
}

#[test]
fn limit_that_shows_later_and_lost_events_are_made_up_for() {
    let mut env = Env::new(NO_SYNC);
    let repo = env.repo("api");
    env.start();
    env.pin(&repo);
    wait_for("the watch", || env.system.watches(&repo.join(".git/refs")));
    env.settle();

    let new = commit(&repo);
    let lost = Event::new(EventKind::Other).set_flag(Flag::Rescan);
    env.system.deliver(Ok(vec![lost]));
    env.wait_for_commit(&repo, &new, MINUTE / 6);

    // For a new folder of a branch like `feature/one`.
    let error =
        notify::Error::new(ErrorKind::MaxFilesWatch).add_path(repo.join(".git/refs/heads/feature"));
    env.system.deliver(Err(vec![error]));
    wait_for("the problem", || !env.problems().is_empty());
    assert!(!env.system.watches(&repo.join(".git")), "half watched");
}

#[test]
fn folder_that_appears_later_is_watched_from_then_on() {
    let mut env = Env::new(NO_SYNC);
    let repo = env.repo("api");
    env.start();
    env.pin(&repo);
    wait_for("the watch", || env.system.watches(&repo.join(".git/refs")));
    let worktrees = repo.join(".git/worktrees");

    fs::create_dir(&worktrees).expect("mkdir");
    let kind = EventKind::Create(CreateKind::Folder);
    let created = Event::new(kind).add_path(worktrees.clone());
    env.system.deliver(Ok(vec![created]));

    wait_for("the watch", || env.system.watches(&worktrees));
    fs::remove_dir(&worktrees).expect("remove");
    // Without an event, a regular look finds out.
    env.pass(MINUTE);
    wait_for("the end of the watch", || !env.system.watches(&worktrees));
}

#[test]
fn repo_that_somebody_works_on_is_looked_at_afterwards() {
    let mut env = Env::new(NO_SYNC);
    let repo = env.repo("api");
    env.start();
    env.pin(&repo);
    wait_for("the first look", || env.record(&repo).head_commit.is_some());
    let before = env.record(&repo).head_commit;

    let turn = RepoTurn::wait(&repo);
    let new = commit(&repo);
    env.system.changed(repo.join(".git/refs/heads/main"));
    for _ in 0..3 {
        env.pass(MINUTE);
        env.settle();
    }
    assert_eq!(env.record(&repo).head_commit, before);

    drop(turn);
    env.wait_for_commit(&repo, &new, 2 * MINUTE);
}

/// The service could look all the time, and would, if a look were what makes it look again.
#[test]
fn looking_again_waits_for_its_time() {
    let mut env = Env::new(NO_SYNC);
    let repo = env.repo("api");
    env.start();
    env.pin(&repo);
    env.settle();
    env.pass(MINUTE);
    env.settle();
    let before = env.record(&repo).head_commit;

    // No event and no time: nobody looks.
    let new = commit(&repo);
    env.settle();
    env.pass(MINUTE / 60);
    env.settle();
    assert_eq!(env.record(&repo).head_commit, before);

    env.wait_for_commit(&repo, &new, 2 * MINUTE);
}

#[test]
fn overdue_sync_runs_once_after_waking_up() {
    let mut env = Env::new("full_sync_minutes = 30");
    env.start();
    env.settle();
    env.pass(29 * MINUTE);
    env.settle();
    assert_eq!(env.syncs(), 0, "too early");

    // Asleep for a night. The network may need a moment.
    env.pass(600 * MINUTE);
    env.settle();
    assert_eq!(env.syncs(), 0, "at once");
    env.pass(MINUTE);
    wait_for("the sync", || env.syncs() == 1);
    env.settle();

    for _ in 0..5 {
        env.pass(5 * MINUTE);
        env.settle();
    }
    assert_eq!(env.syncs(), 1, "one is enough");
    env.pass(5 * MINUTE);
    wait_for("the next sync", || env.syncs() == 2);
    assert!(env.status().sync.last_local.is_some());
}

#[test]
fn sync_of_the_user_counts_and_zero_means_never() {
    let mut env = Env::new("full_sync_minutes = 30");
    env.start();
    env.settle();
    env.pass(29 * MINUTE);
    env.client().sync_full().expect("sync");
    env.settle();
    env.pass(29 * MINUTE);
    env.settle();
    assert_eq!(env.syncs(), 1);
    env.pass(MINUTE);
    wait_for("the sync", || env.syncs() == 2);
    drop(env);

    let mut env = Env::new(NO_SYNC);
    env.start();
    for _ in 0..3 {
        env.settle();
        env.pass(10_000 * MINUTE);
    }
    env.settle();
    assert_eq!(env.syncs(), 0);
}

/// Nothing tells of the edit, so only the regular look can find it.
#[test]
fn edit_is_found_without_a_watcher() {
    let mut env = Env::new(NO_SYNC);
    let look = ConfigLook {
        interval: Duration::from_millis(50),
        ..slow_look()
    };
    env.background = Background::new(Box::new(Arc::clone(&env.clock)), env.system.starter(), look);
    env.start();

    env.edit("active_days = 0");
    wait_for("the edit", || env.uses_active_days(0));
}

#[test]
fn broken_config_watcher_is_not_replaced_all_the_time() {
    let mut env = Env::new(NO_SYNC);
    let starts = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&starts);
    let system = Arc::new(FakeSystem::default());
    let look = ConfigLook {
        start_watcher: Box::new(move |mut on_events| {
            count.fetch_add(1, Ordering::SeqCst);
            on_events(Err(vec![notify::Error::generic("broken")]));
            Ok(Box::new(FakeWatcher(Arc::clone(&system))))
        }),
        ..slow_look()
    };
    env.background = Background::new(Box::new(Arc::clone(&env.clock)), env.system.starter(), look);
    env.start();

    // Each of these makes the thread go round once more.
    for active_days in 1..5 {
        env.edit(&format!("active_days = {active_days}"));
        env.background.wake();
        wait_for("the edit", || env.uses_active_days(active_days));
    }
    assert_eq!(starts.load(Ordering::SeqCst), 1);
}

/// The user may have removed a watch root by mistake while no service ran.
#[test]
fn sync_after_a_restart_leaves_time_after_an_edit() {
    let mut env = Env::new("full_sync_minutes = 30");
    env.start();
    env.client().sync_full().expect("sync");
    env.stop();
    let state = env.open_state();
    let long_ago = "UPDATE local_catalog_sync_runs SET started_at = 1, finished_at = 1";
    let changed = state
        .db()
        .with_write(|conn| Ok(conn.execute(long_ago, [])?));
    assert_eq!(changed.expect("backdate"), 1);
    drop(state);

    // An old version comes back, and keeps its time.
    env.edit("full_sync_minutes = 30");
    let backup = env.path("config.bak");
    fs::rename(env.path("config.toml"), &backup).expect("rename");
    let file = File::options().write(true).open(&backup).expect("open");
    file.set_modified(SystemTime::UNIX_EPOCH).expect("time");
    fs::rename(&backup, env.path("config.toml")).expect("rename");
    env.background = Background::new(
        Box::new(Arc::clone(&env.clock)),
        env.system.starter(),
        slow_look(),
    );
    env.shutdown = Arc::new(Shutdown::new().expect("shutdown"));
    env.start();
    env.settle();
    env.pass(20 * MINUTE);
    env.settle();
    env.pass(5 * MINUTE);
    env.settle();
    assert_eq!(env.syncs(), 1, "too early");
    env.pass(5 * MINUTE);
    wait_for("the sync", || env.syncs() == 2);
}

#[test]
fn edit_applies_to_the_active_projects_and_the_timer() {
    let mut env = Env::new(NO_SYNC);
    let repo = env.repo("api");
    env.start();
    let mut client = env.client();
    client.add_repo(&repo).expect("add");
    client.mark_opened(&repo).expect("open");
    wait_for("the watch", || {
        env.pass(Duration::from_secs(1));
        env.system.watches(&repo.join(".git"))
    });

    // Only pinned projects are active then.
    env.edit("active_days = 0\nfull_sync_minutes = 30");
    env.background.wake();
    wait_for("the edit", || env.uses_active_days(0));
    wait_for("the end of the watch", || {
        env.pass(Duration::from_secs(1));
        !env.system.watches(&repo.join(".git"))
    });

    env.settle();
    env.pass(30 * MINUTE);
    env.settle();
    // Is overdue when the steps above took long, and then waits for a minute.
    env.pass(MINUTE);
    wait_for("the sync", || env.syncs() == 1);
}

/// It removes what is under a watch root that is gone.
#[test]
fn sync_after_an_edit_comes_a_whole_interval_later() {
    let mut env = Env::new("full_sync_minutes = 30");
    env.start();
    env.settle();
    env.pass(29 * MINUTE);
    env.settle();

    env.edit("active_days = 0\nfull_sync_minutes = 20");
    env.background.wake();
    wait_for("the edit", || env.uses_active_days(0));
    env.settle();
    env.pass(19 * MINUTE);
    env.settle();
    assert_eq!(env.syncs(), 0, "too early");

    env.pass(MINUTE);
    wait_for("the sync", || env.syncs() == 1);
}

#[test]
fn failed_sync_waits_as_long_as_any_other() {
    let mut env = Env::new("full_sync_minutes = 30");
    let root = env.path("code");
    fs::create_dir(&root).expect("mkdir");
    env.start();
    env.client().add_root(&root).expect("root");
    let first = env.syncs();
    // More repos than allowed, which makes every sync fail.
    for name in ["one", "two"] {
        init(&root.join(name));
    }
    let shared_config =
        "watch_roots = [\"ROOT\"]\n[limits]\nmax_repos = 1\n[service]\nfull_sync_minutes = 30\n";
    drop(env.client());
    env.shutdown.trigger();
    let ended = env.server.take().expect("server").join().expect("thread");
    ended.expect("clean stop");
    let config = shared_config.replace("ROOT", root.to_str().expect("utf8"));
    fs::write(env.path("config.toml"), config).expect("config");
    let system = Arc::clone(&env.system);
    env.background = Background::new(
        Box::new(Arc::clone(&env.clock)),
        system.starter(),
        slow_look(),
    );
    env.shutdown = Arc::new(Shutdown::new().expect("shutdown"));
    env.start();
    env.settle();

    env.pass(30 * MINUTE);
    wait_for("a failed sync", || env.syncs() == first + 1);
    for _ in 0..5 {
        env.pass(5 * MINUTE);
        env.settle();
    }

    assert_eq!(env.syncs(), first + 1, "in a loop");
    env.pass(5 * MINUTE);
    wait_for("the next one", || env.syncs() == first + 2);
}

const WITH_A_HOST: &str = r#"
full_sync_minutes = 30
[[remotes]]
name = "acme"
provider = "github"
path = "acme"
clone_root = "/tmp/wp-nothing-is-cloned"
"#;

#[test]
fn background_sync_makes_way_for_a_request_and_comes_back() {
    let mut env = Env::new(WITH_A_HOST);
    env.start();
    env.settle();
    let mut events = env.client().subscribe().expect("subscribe");
    let hangs = |calls| {
        wait_for("a call", || env.host.calls.load(Ordering::SeqCst) == calls);
        let running = env.status().sync.running.expect("a running sync");
        assert_eq!(running.scope, "full");
    };
    env.pass(30 * MINUTE);
    hangs(1);

    let started = Instant::now();
    env.client().reset_database().expect("reset");

    assert!(started.elapsed() < HANG / 2, "had to wait");
    let finished = loop {
        let event = events.next_event(HANG).expect("event");
        if event.event == "sync.finished" {
            break event;
        }
    };
    assert_eq!(finished.ok, Some(false));
    assert_eq!(env.syncs(), 0);
    assert_eq!(env.problems(), [], "making way is no failure");
    env.pass(MINUTE / 2);
    env.settle();
    assert_eq!(env.host.calls.load(Ordering::SeqCst), 1, "at once");
    env.pass(MINUTE / 2);
    hangs(2);
}

/// A sync reads a repo, the user commits, and then the sync saves what it has read.
#[test]
fn what_a_sync_overwrites_is_looked_at_again() {
    let mut env = Env::new(WITH_A_HOST);
    let repo = env.repo("api");
    env.start();
    env.pin(&repo);
    env.pass(30 * MINUTE);
    wait_for("a call", || env.host.calls.load(Ordering::SeqCst) == 1);
    let new = commit(&repo);
    env.system.changed(repo.join(".git/refs/heads/main"));
    env.wait_for_commit(&repo, &new, MINUTE / 6);

    let state = env.open_state();
    let overwrite = state.db().with_write(|conn| {
        conn.execute("UPDATE locations SET head_commit = 'old'", [])?;
        Ok(())
    });
    overwrite.expect("overwrite");
    let refused = env.client().convert_repo(&repo, ConvertTarget::Bare, false);
    refused.expect_err("no upstream, but the sync has made way");

    env.wait_for_commit(&repo, &new, MINUTE / 6);
}

#[test]
fn background_sync_does_not_hold_up_the_end_of_the_service() {
    let mut env = Env::new(WITH_A_HOST);
    env.start();
    env.settle();
    env.pass(30 * MINUTE);
    wait_for("a call", || env.host.calls.load(Ordering::SeqCst) == 1);

    let started = Instant::now();
    env.shutdown.trigger();
    let ended = env.server.take().expect("server").join().expect("thread");

    ended.expect("clean stop");
    // Less than the time that running requests get.
    assert!(started.elapsed() < Limits::default().shutdown_grace);
}

fn due_in(timer: &mut SyncTimer, now: u32, interval: u32) -> Duration {
    timer.due(now * MINUTE, interval * MINUTE) - now * MINUTE
}

#[test]
fn timer_starts_where_the_last_sync_was() {
    let mut never = SyncTimer::new(100 * MINUTE, None);
    assert_eq!(due_in(&mut never, 100, 30), 30 * MINUTE);

    let mut recent = SyncTimer::new(100 * MINUTE, Some(20 * MINUTE));
    assert_eq!(due_in(&mut recent, 100, 30), 10 * MINUTE);
    // Another interval holds at once.
    assert_eq!(due_in(&mut recent, 101, 60), 39 * MINUTE);

    let mut old = SyncTimer::new(MINUTE, Some(5000 * MINUTE));
    assert_eq!(due_in(&mut old, 1, 30), SETTLE, "older than the clock");
    assert_eq!(due_in(&mut old, 2, 30), Duration::ZERO);
}

#[test]
fn timer_waits_again_when_the_machine_sleeps_before_an_overdue_sync() {
    let mut timer = SyncTimer::new(100 * MINUTE, Some(50 * MINUTE));
    assert_eq!(due_in(&mut timer, 100, 30), SETTLE);
    assert_eq!(due_in(&mut timer, 500, 30), SETTLE);
    assert_eq!(due_in(&mut timer, 501, 30), Duration::ZERO);

    timer.postpone(502 * MINUTE);
    assert_eq!(due_in(&mut timer, 501, 30), MINUTE);
    timer.restart(502 * MINUTE);
    assert_eq!(due_in(&mut timer, 502, 30), 30 * MINUTE);
}

#[test]
fn clock_of_the_system_goes_on() {
    let before = SystemClock.now();
    thread::sleep(Duration::from_millis(2));
    assert!(before > Duration::ZERO);
    assert!(SystemClock.now() > before);
}
