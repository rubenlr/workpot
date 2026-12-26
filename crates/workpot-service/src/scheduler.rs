//! Starts what the service does without being asked, and stops it: looking at the active projects,
//! see [`watch`], a full sync now and then, polling merge requests, see [`mr_poller`], telling the
//! user about them, see [`notify_user`], and taking up edits of the configuration, see
//! [`config_watch`].

use crate::config_watch::{self, ConfigLook, ConfigMail};
use crate::methods;
use crate::mr_poller::{self, MrPoller};
use crate::notify_user::{self, Notifications};
use crate::protocol::{Problem, error_code, problem_code};
use crate::server::{Shared, unix_now};
use crate::watch::{self, Mail, StartWatcher, Unwatched};
use rustix::time::{ClockId, clock_gettime};
use std::ops::ControlFlow;
use std::os::unix::fs::MetadataExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use std::{fs, io};
use workpot_core::domain::{Change, RepoChange};

/// Timers of a thread stand still while the machine sleeps. Whoever waits looks at the clock this
/// often, so that overdue work starts soon after it wakes up.
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// A sync that is due for longer than [`LATE`] waits this long: the service has just started or
/// the machine has just woken up, and may have no network yet.
pub(crate) const SETTLE: Duration = Duration::from_secs(60);
pub(crate) const LATE: Duration = Duration::from_secs(60);

/// When to try again after a sync made way for a request.
const RETRY: Duration = Duration::from_secs(60);

const JOIN_INTERVAL: Duration = Duration::from_millis(5);

/// How long a thread that panicked takes to notice that the service stops.
const PANIC_WAIT: Duration = Duration::from_millis(100);

/// Time since some moment in the past. Goes on while the machine sleeps, other than
/// [`Instant`] does on every system.
pub(crate) trait Clock: Send + Sync {
    fn now(&self) -> Duration;
}

pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        #[cfg(target_os = "linux")]
        let clock = ClockId::Boottime;
        // Counts the time asleep there.
        #[cfg(not(target_os = "linux"))]
        let clock = ClockId::Monotonic;
        // Fails only for times before the start of the clock.
        Duration::try_from(clock_gettime(clock)).unwrap_or_default()
    }
}

/// What arrives for a thread while it works or waits.
#[derive(Default)]
pub(crate) struct Mailbox<T> {
    mail: Mutex<Option<T>>,
    arrived: Condvar,
}

impl<T: Default> Mailbox<T> {
    pub(crate) fn post(&self, write: impl FnOnce(&mut T)) {
        write(self.mail().get_or_insert_default());
        self.arrived.notify_one();
    }

    /// All mail since the last call. Waits for some, up to `timeout`.
    pub(crate) fn wait(&self, timeout: Duration) -> T {
        let (mut mail, _) = self
            .arrived
            .wait_timeout_while(self.mail(), timeout, |mail| mail.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        mail.take().unwrap_or_default()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.mail().is_none()
    }

    fn mail(&self) -> MutexGuard<'_, Option<T>> {
        self.mail.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the threads of the background share with the rest of the service.
pub(crate) struct Background {
    pub(crate) clock: Box<dyn Clock>,
    pub(crate) start_watcher: StartWatcher,
    pub(crate) config_look: ConfigLook,
    pub(crate) mail: Mailbox<Mail>,
    pub(crate) config_mail: Mailbox<ConfigMail>,
    /// Set while the thread that watches reads a repo. It needs nothing of the service then.
    pub(crate) is_reading: AtomicBool,
    pub(crate) unwatched: Mutex<Option<Unwatched>>,
    pub(crate) mrs: MrPoller,
    pub(crate) notifications: Notifications,
    /// Wakes the thread that syncs.
    alarm: Mailbox<()>,
    is_stopping: AtomicBool,
    /// For callbacks of the watcher, which can outlive the service.
    this: Weak<Self>,
}

/// The running threads.
pub(crate) struct Threads {
    watching: Option<JoinHandle<()>>,
    syncing: Option<JoinHandle<()>>,
    configuring: Option<JoinHandle<()>>,
    polling: Option<JoinHandle<()>>,
    notifying: Option<JoinHandle<()>>,
}

impl Background {
    pub(crate) fn of_this_system() -> Arc<Self> {
        Self::new(
            Box::new(SystemClock),
            watch::start_watcher(),
            ConfigLook {
                start_watcher: watch::start_watcher(),
                interval: LONGEST_WAIT,
            },
        )
    }

    pub(crate) fn new(
        clock: Box<dyn Clock>,
        start_watcher: StartWatcher,
        config_look: ConfigLook,
    ) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            clock,
            start_watcher,
            config_look,
            mail: Mailbox::default(),
            config_mail: Mailbox::default(),
            is_reading: AtomicBool::new(false),
            unwatched: Mutex::default(),
            mrs: MrPoller::default(),
            notifications: Notifications::default(),
            alarm: Mailbox::default(),
            is_stopping: AtomicBool::new(false),
            this: this.clone(),
        })
    }

    pub(crate) fn this(&self) -> Weak<Self> {
        self.this.clone()
    }

    /// The threads hold on to the catalog only while they use it.
    pub(crate) fn start(shared: &Arc<Shared>) -> Threads {
        Threads {
            watching: spawn("workpot-watch", shared, watch::run),
            syncing: spawn("workpot-sync", shared, sync_now_and_then),
            configuring: spawn("workpot-config", shared, config_watch::run),
            polling: spawn("workpot-mrs", shared, mr_poller::run),
            notifying: spawn("workpot-notify", shared, notify_user::run),
        }
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.is_stopping.load(Ordering::SeqCst)
    }

    /// Tell the threads to end soon.
    pub(crate) fn stop(&self) {
        self.is_stopping.store(true, Ordering::SeqCst);
        self.wake();
    }

    /// Make the threads look at the clock, and at the configuration.
    pub(crate) fn wake(&self) {
        self.config_mail.post(|_| {});
        self.mail.post(|_| {});
        self.alarm.post(|()| {});
        self.mrs.alarm.post(|()| {});
    }

    /// Wait for the threads after [`Self::stop`]. Returns whether they are done with the catalog.
    pub(crate) fn join(&self, threads: Threads, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        // Reading a big repo takes a while. Whoever does that may as well be cut off.
        let ends = |thread: Option<JoinHandle<()>>, may_be_cut_off: &dyn Fn() -> bool| {
            let Some(thread) = thread else { return true };
            while !thread.is_finished() {
                if may_be_cut_off() {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                thread::sleep(JOIN_INTERVAL);
            }
            // Panics are caught inside.
            thread.join().is_ok()
        };
        let is_reading = || self.is_reading.load(Ordering::SeqCst);
        let is_done = ends(threads.watching, &is_reading)
            && ends(threads.syncing, &|| false)
            && ends(threads.configuring, &|| false)
            && ends(threads.polling, &|| false);
        // The last poll can have brought news.
        self.notifications.close();
        is_done && ends(threads.notifying, &|| false)
    }

    /// Called for every change of the catalog and the configuration, on the thread that made it.
    pub(crate) fn note_change(&self, change: &Change) {
        match change {
            // These make no project active.
            Change::Repo {
                change: RepoChange::Branches | RepoChange::Worktrees,
                ..
            }
            | Change::ConfigInvalid => {}
            Change::Catalog | Change::Repo { .. } => {
                self.mail.post(|mail| mail.catalog_changed = true);
            }
            Change::Config => {
                self.mail.post(|mail| mail.catalog_changed = true);
                // Both timers go by the configuration.
                self.alarm.post(|()| {});
                self.mrs.alarm.post(|()| {});
            }
        }
    }

    pub(crate) fn unwatched(&self) -> MutexGuard<'_, Option<Unwatched>> {
        self.unwatched
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn problem(&self) -> Option<Problem> {
        let message = self.unwatched().as_ref()?.to_string();
        Some(Problem::new(problem_code::PROJECTS_NOT_WATCHED, message))
    }

    /// Time from now until `due`, but not longer than anybody should wait.
    pub(crate) fn wait_until(&self, due: Duration) -> Duration {
        due.saturating_sub(self.clock.now()).min(LONGEST_WAIT)
    }
}

fn spawn(
    name: &str,
    shared: &Arc<Shared>,
    run: fn(&Weak<Shared>, &Background),
) -> Option<JoinHandle<()>> {
    let background = Arc::clone(&shared.background);
    let shared = Arc::downgrade(shared);
    thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            // A bug that one repo causes must not end this for all of them until a restart.
            while catch_unwind(AssertUnwindSafe(|| run(&shared, &background))).is_err() {
                log::error!("a background thread panicked");
                let restart = Instant::now() + RETRY;
                while Instant::now() < restart && !background.is_stopping() {
                    thread::sleep(PANIC_WAIT);
                }
            }
        })
        .inspect_err(|e| log::error!("could not start the thread {name}: {e}"))
        .ok()
}

fn sync_now_and_then(shared: &Weak<Shared>, background: &Background) {
    let Some(mut timer) = shared
        .upgrade()
        .map(|shared| SyncTimer::new(background.clock.now(), age_at_start(&shared)))
    else {
        return;
    };
    let mut seen = Seen::default();
    while !background.is_stopping() {
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let step = sync_when_due(&shared, background, &mut timer, &mut seen);
        drop(shared);
        if let ControlFlow::Break(pause) = step {
            background.alarm.wait(pause);
        }
    }
}

/// What has started the timer again.
#[derive(Default, PartialEq, Eq)]
struct Seen {
    /// Counts the ones that users ask for, too.
    full_syncs: u64,
    /// The next sync removes the repos of a watch root that is gone. After an edit of the file, the
    /// user has a whole interval to notice a mistake.
    config_edits: u64,
}

/// Breaks with the time to wait when nothing is due.
fn sync_when_due(
    shared: &Shared,
    background: &Background,
    timer: &mut SyncTimer,
    seen: &mut Seen,
) -> ControlFlow<Duration> {
    let minutes = match shared.state().config_snapshot() {
        Ok(config) => config.service.full_sync_minutes,
        Err(e) => {
            log::error!("cannot read the configuration: {e}");
            0
        }
    };
    let now = background.clock.now();
    // After the interval: an edit in between must not make a sync due at once.
    let current = Seen {
        full_syncs: shared.turns.full_syncs(),
        config_edits: shared.state().config_edits(),
    };
    if current != *seen {
        *seen = current;
        timer.restart(now);
    }
    if minutes == 0 {
        return ControlFlow::Break(LONGEST_WAIT);
    }
    let due = timer.due(now, Duration::from_secs(u64::from(minutes) * 60));
    if due > now {
        return ControlFlow::Break(background.wait_until(due));
    }
    log::debug!("background sync: start");
    match methods::sync_in_background(shared, seen.config_edits) {
        Ok(()) => log::debug!("background sync: done"),
        Err(e) if e.code == error_code::CANCELLED => {
            log::info!("background sync: made way for a request or a new configuration");
            timer.postpone(background.clock.now() + RETRY);
        }
        Err(e) if e.code == error_code::STOPPING => {}
        Err(e) => log::warn!("background sync failed: {}", e.message),
    }
    ControlFlow::Continue(())
}

/// Time since the last sync or, when that was later, since the configuration was changed. The user
/// may have edited the file while no service ran.
fn age_at_start(shared: &Shared) -> Option<Duration> {
    let age = age_of_file(shared.state().config_path())
        .inspect_err(|e| log::warn!("cannot tell when config.toml was changed: {e}"))
        .unwrap_or_default();
    Some(age_of_last_sync(shared)?.min(age))
}

/// Time since the file, or a link to it, was written or put there. An older file that takes its place
/// keeps the time of its content, but not the one of its status.
fn age_of_file(path: &Path) -> io::Result<Duration> {
    let changed = fs::metadata(path)?
        .ctime()
        .max(fs::symlink_metadata(path)?.ctime());
    let seconds = unix_now() - changed;
    Ok(Duration::from_secs(u64::try_from(seconds).unwrap_or(0)))
}

/// `None` when there was none, or nobody knows.
fn age_of_last_sync(shared: &Shared) -> Option<Duration> {
    let status = shared
        .state()
        .catalog_status()
        .inspect_err(|e| log::warn!("cannot tell when the last sync was: {e}"))
        .ok()?;
    // Every full sync ends with a local one.
    let seconds = unix_now() - status.last_local_sync?.finished_at;
    Some(Duration::from_secs(u64::try_from(seconds).unwrap_or(0)))
}

/// Tells when the next full sync is due: some time after the end of the last one, however that
/// went. So one that fails is not tried again at once.
struct SyncTimer {
    since: Duration,
    /// Age of the last sync at `since`.
    age: Duration,
    not_before: Option<Duration>,
}

impl SyncTimer {
    /// Without a last sync, a whole interval passes before the first one.
    fn new(now: Duration, age: Option<Duration>) -> Self {
        Self {
            since: now,
            age: age.unwrap_or_default(),
            not_before: None,
        }
    }

    fn restart(&mut self, now: Duration) {
        *self = Self::new(now, None);
    }

    fn postpone(&mut self, until: Duration) {
        self.not_before = Some(until);
    }

    fn due(&mut self, now: Duration, interval: Duration) -> Duration {
        let age = self.age + now.saturating_sub(self.since);
        let Some(late) = age.checked_sub(interval) else {
            return now + (interval - age);
        };
        match self.not_before {
            Some(time) if now <= time + LATE => time,
            None if late <= LATE => now,
            _ => {
                let settled = now + SETTLE;
                self.postpone(settled);
                settled
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
