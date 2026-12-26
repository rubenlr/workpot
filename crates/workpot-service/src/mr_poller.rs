//! Asks the hosts for the MRs of the user now and then, see [`run`].
//!
//! One thread tells which hosts are due. Each host is then asked on a thread of its own, so that
//! one that does not answer delays no other. No host is asked twice at the same time.

use crate::protocol::{ErrorBody, Event, EventMergeRequest, MergeRequestHost, event, host_state};
use crate::scheduler::{Background, LATE, LONGEST_WAIT, Mailbox, SETTLE};
use crate::server::{Shared, unix_now};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::Duration;
use workpot_core::domain::config::{DEFAULT_POLL_SECONDS, RemoteHost, RemoteProvider};
use workpot_core::infra::remote_provider::RemoteErrorKind;
use workpot_core::services::merge_requests::{HostRecord, HostRefresh};
use workpot_core::services::mr_hosts::HostLogin;
use workpot_core::{Result, WorkpotError};

/// The wait for a host doubles with each failure up to this.
const LONGEST_FAILURE_WAIT: Duration = Duration::from_secs(15 * 60);

/// Time between two looks for a login where there was none. Runs a program or two each time.
const LOGIN_LOOK: Duration = Duration::from_secs(5 * 60);

/// How often somebody who waits for a poll looks whether that still makes sense.
const LOOK_AROUND: Duration = Duration::from_millis(100);

/// Pause while a request needs the catalog for itself.
const GIVE_WAY: Duration = Duration::from_millis(10);

#[derive(Default)]
pub(crate) struct MrPoller {
    /// By host name, in lower case. Do not take a lock of the catalog while holding this.
    hosts: Mutex<BTreeMap<String, HostPoll>>,
    /// An attempt has ended.
    ended: Condvar,
    /// Wakes the thread that tells which hosts are due.
    pub(crate) alarm: Mailbox<()>,
}

/// What this service knows about polling one host. What must survive a restart is in the catalog.
#[derive(Default)]
struct HostPoll {
    /// `None` until the first look.
    login: Option<HostLogin>,
    /// Waits count from here, on the clock of the background. `None` when there is none to wait
    /// for, for example because it was never asked.
    since: Option<Duration>,
    /// Zero after a success.
    failure_wait: Duration,
    failure: Option<Failure>,
    has_warned: bool,
    is_running: bool,
    /// Do not wait until it is due.
    is_asked_for: bool,
    /// How many attempts have ended.
    attempts: u64,
}

#[derive(Debug, Clone)]
struct Failure {
    kind: RemoteErrorKind,
    /// Safe to show.
    message: String,
}

/// How an attempt went.
enum Ending {
    Polled(RemoteHost),
    NoLogin(HostLogin),
    /// Without a host when it was not possible to find out whether there is a login.
    Failed(Option<RemoteHost>, Failure),
    /// The service stops, or a request needs the catalog for itself.
    Cancelled,
}

impl HostPoll {
    /// Goes on where the service before has stopped. Its times are of a clock that somebody can
    /// have set since, so no wait gets longer than it was.
    fn resume(record: Option<&HostRecord>, now: Duration) -> Self {
        let seconds = |from: i64, to: i64| {
            Duration::from_secs(u64::try_from(to.saturating_sub(from)).unwrap_or(0))
        };
        let Some(record) = record else {
            return Self::default();
        };
        let mut poll = Self::default();
        if let (Some(message), Some(failed_at)) = (&record.last_error, record.last_error_at) {
            let next = record.next_attempt_at.unwrap_or(failed_at);
            poll.failure_wait = seconds(failed_at, next).min(LONGEST_FAILURE_WAIT);
            let left = seconds(unix_now(), next).min(poll.failure_wait);
            if !left.is_zero() {
                // The clock of the background can be younger than the failure.
                poll.failure_wait = poll.failure_wait.min(now + left);
                poll.since = Some(now + left - poll.failure_wait);
            }
            poll.failure = Some(Failure {
                kind: record.last_error_kind.unwrap_or(RemoteErrorKind::Failed),
                message: message.clone(),
            });
        } else if let Some(succeeded_at) = record.last_success_at {
            // So that a service that restarts again and again does not ask each time.
            poll.since = now.checked_sub(seconds(succeeded_at, unix_now()));
        }
        poll
    }

    /// When to ask next without being told to. `None` stands for at once.
    fn due(&self, interval: Duration) -> Option<Duration> {
        let has_no_login = matches!(
            self.login,
            Some(HostLogin::Missing(_) | HostLogin::CliMissing(_))
        );
        let interval = if has_no_login {
            interval.max(LOGIN_LOOK)
        } else {
            interval.max(self.failure_wait)
        };
        Some(self.since? + interval)
    }

    /// Whether the host wants to be left alone, whoever asks.
    fn is_limited(&self, now: Duration) -> bool {
        self.failure
            .as_ref()
            .is_some_and(|failure| failure.kind == RemoteErrorKind::RateLimited)
            && self
                .since
                .is_some_and(|since| now < since + self.failure_wait)
    }

    /// The first failure is a warning. Without the VPN, a host can be away for hours.
    fn fail(&mut self, name: &str, failure: Failure, now: Duration, interval: Duration) {
        // Somebody who tries again and again must not make the service wait for longer.
        let was_due = self.due(interval).is_none_or(|due| due <= now);
        let longest = match failure.kind {
            // The user can change that at any time, and wants to see that it has helped.
            RemoteErrorKind::NoLogin | RemoteErrorKind::CliMissing => LOGIN_LOOK,
            _ => LONGEST_FAILURE_WAIT,
        };
        let shortest = (interval * 2).min(longest);
        let wait = self.failure_wait * if was_due { 2 } else { 1 };
        self.failure_wait = wait.clamp(shortest, longest);
        let level = if self.has_warned {
            log::Level::Debug
        } else {
            log::Level::Warn
        };
        let message = &failure.message;
        log::log!(level, "cannot poll merge requests of {name}: {message}");
        self.has_warned = true;
        self.since = Some(now);
        self.failure = Some(failure);
    }

    fn lose_login(&mut self, name: &str, login: HostLogin, now: Duration) {
        if matches!(self.login, Some(HostLogin::Found(_))) {
            log::warn!("no login for {name} any more; its merge requests are not polled");
        }
        self.login = Some(login);
        self.since = Some(now);
        self.failure = None;
        self.failure_wait = Duration::ZERO;
    }

    fn succeed(&mut self, name: &str, now: Duration) {
        if self.has_warned {
            log::info!("merge requests of {name} can be polled again");
        }
        self.has_warned = false;
        self.since = Some(now);
        self.failure = None;
        self.failure_wait = Duration::ZERO;
    }

    fn state(&self, has_answered: bool) -> &'static str {
        match (&self.failure, &self.login) {
            (Some(failure), _) => match failure.kind {
                RemoteErrorKind::CliMissing => host_state::CLI_MISSING,
                RemoteErrorKind::NoLogin => host_state::NO_LOGIN,
                RemoteErrorKind::Unreachable => host_state::UNREACHABLE,
                RemoteErrorKind::RateLimited => host_state::RATE_LIMITED,
                RemoteErrorKind::Failed => host_state::FAILED,
            },
            (None, Some(HostLogin::Missing(_))) => host_state::NO_LOGIN,
            (None, Some(HostLogin::CliMissing(_))) => host_state::CLI_MISSING,
            (None, Some(HostLogin::Found(_)) | None) if has_answered => host_state::OK,
            (None, Some(HostLogin::Found(_)) | None) => host_state::PENDING,
        }
    }

    fn provider(&self) -> Option<RemoteProvider> {
        match self.login.as_ref()? {
            HostLogin::Found(host) => Some(host.provider),
            HostLogin::Missing(provider) | HostLogin::CliMissing(provider) => *provider,
        }
    }
}

impl MrPoller {
    fn hosts(&self) -> MutexGuard<'_, BTreeMap<String, HostPoll>> {
        self.hosts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take up the hosts that are in the catalog and the configuration now, and return what is
    /// stored about them.
    fn look_for_hosts(&self, shared: &Shared) -> Result<BTreeMap<String, HostRecord>> {
        let (names, records) = {
            let state = shared.state();
            (
                state.possible_merge_request_hosts()?,
                state.merge_request_hosts()?,
            )
        };
        let records: BTreeMap<String, HostRecord> = records
            .into_iter()
            .map(|record| (record.host.host.to_ascii_lowercase(), record))
            .filter(|(name, _)| names.contains(name))
            .collect();
        let now = shared.background.clock.now();
        let mut hosts = self.hosts();
        hosts.retain(|name, poll| poll.is_running || names.contains(name));
        for name in names {
            let record = records.get(&name);
            hosts
                .entry(name)
                .or_insert_with(|| HostPoll::resume(record, now));
        }
        Ok(records)
    }

    /// Take the hosts that are to be asked now. The other part is the time until the next one is.
    ///
    /// Until `rested`, only those are taken that somebody has asked for.
    fn take_due(
        &self,
        now: Duration,
        interval: Option<Duration>,
        rested: Duration,
    ) -> (Vec<String>, Duration) {
        let mut taken = Vec::new();
        let mut next = LONGEST_WAIT;
        for (name, poll) in &mut *self.hosts() {
            if poll.is_running {
                continue;
            }
            let wait = interval.map(|interval| {
                let due = poll.due(interval).unwrap_or_default();
                due.max(rested).saturating_sub(now)
            });
            if poll.is_asked_for || wait == Some(Duration::ZERO) {
                poll.is_running = true;
                taken.push(name.clone());
            } else if let Some(wait) = wait {
                next = next.min(wait);
            }
        }
        (taken, next)
    }

    fn end(&self, name: &str, ending: Ending, background: &Background, interval: Duration) {
        // Not when it has begun, or a host that needs long for each answer would get no pause.
        let now = background.clock.now();
        if let Some(poll) = self.hosts().get_mut(name) {
            poll.is_running = false;
            let is_over = match ending {
                Ending::Cancelled => false,
                Ending::Polled(host) => {
                    poll.login = Some(HostLogin::Found(host));
                    poll.succeed(name, now);
                    true
                }
                Ending::NoLogin(login) => {
                    poll.lose_login(name, login, now);
                    true
                }
                Ending::Failed(host, failure) => {
                    if let Some(host) = host {
                        poll.login = Some(HostLogin::Found(host));
                    }
                    poll.fail(name, failure, now, interval);
                    true
                }
            };
            if is_over {
                poll.is_asked_for = false;
                poll.attempts += 1;
            }
        }
        self.ended.notify_all();
        self.alarm.post(|()| {});
    }

    /// After a reset of the catalog, nothing is known that a poll could wait for.
    pub(crate) fn start_anew(&self, background: &Background) {
        let now = background.clock.now();
        for poll in self.hosts().values_mut() {
            if !poll.is_limited(now) {
                poll.since = None;
            }
        }
        self.alarm.post(|()| {});
    }

    /// Poll all hosts now, and wait for the answers. A poll that runs already counts. Leaves out a
    /// host that limits the requests until its wait is over.
    pub(crate) fn refresh(
        &self,
        shared: &Shared,
        wanted: &dyn Fn() -> bool,
    ) -> std::result::Result<(), ErrorBody> {
        if let Err(e) = self.look_for_hosts(shared) {
            log::error!("cannot tell which hosts to poll: {e}");
        }
        let now = shared.background.clock.now();
        let mut hosts = self.hosts();
        let mut awaited = Vec::new();
        for (name, poll) in &mut *hosts {
            if !poll.is_limited(now) {
                // Also when it runs already, in case that attempt has to give way.
                poll.is_asked_for = true;
                awaited.push((name.clone(), poll.attempts));
            }
        }
        self.alarm.post(|()| {});
        while awaited.iter().any(|(name, attempts)| {
            hosts
                .get(name)
                .is_some_and(|poll| poll.attempts == *attempts)
        }) {
            if shared.background.is_stopping() {
                return Err(ErrorBody::stopping());
            }
            if !wanted() {
                return Err(ErrorBody::cancelled());
            }
            (hosts, _) = self
                .ended
                .wait_timeout(hosts, LOOK_AROUND)
                .unwrap_or_else(PoisonError::into_inner);
        }
        Ok(())
    }

    /// All hosts that can have MRs of the user, as far as they are known.
    pub(crate) fn describe_hosts(&self, shared: &Shared) -> Result<Vec<MergeRequestHost>> {
        let records = self.look_for_hosts(shared)?;
        let interval = poll_interval(shared);
        let (now, unix_now) = (shared.background.clock.now(), unix_now());
        let hosts = self.hosts();
        Ok(hosts
            .iter()
            .map(|(name, poll)| {
                let record = records.get(name);
                let last_success_at = record.and_then(|record| record.last_success_at);
                let provider = poll
                    .provider()
                    .or_else(|| record.map(|record| record.host.provider));
                let next_attempt_at = interval.map(|interval| {
                    let left = poll.due(interval).map_or(0, |due| {
                        i64::try_from(due.saturating_sub(now).as_secs()).unwrap_or(i64::MAX)
                    });
                    unix_now.saturating_add(left)
                });
                MergeRequestHost {
                    host: name.clone(),
                    provider: provider.map(|provider| provider.as_str().to_string()),
                    state: poll.state(last_success_at.is_some()).to_string(),
                    last_success_at,
                    next_attempt_at,
                    error: poll.failure.as_ref().map(|failure| failure.message.clone()),
                    incomplete: record.and_then(|record| record.incomplete.clone()),
                }
            })
            .collect())
    }
}

/// `None` when polling is off.
fn poll_interval(shared: &Shared) -> Option<Duration> {
    let seconds = match shared.state().config() {
        Ok(config) => config.merge_requests.poll_seconds,
        Err(e) => {
            log::error!("cannot read the configuration: {e}");
            0
        }
    };
    (seconds > 0).then(|| Duration::from_secs(seconds.into()))
}

/// For the waits after failures, also when only the user starts polls.
fn failure_interval(shared: &Shared) -> Duration {
    poll_interval(shared).unwrap_or(Duration::from_secs(DEFAULT_POLL_SECONDS.into()))
}

/// Poll each host when it is due, until the service stops.
pub(crate) fn run(shared: &Weak<Shared>, background: &Background) {
    let poller = &background.mrs;
    // Ends only after all of its threads: whoever waits for this one waits for them, too.
    thread::scope(|scope| {
        let mut looked_at = background.clock.now();
        // The clock counts from the start of the machine, which may have no network yet.
        let mut rested = SETTLE;
        while !background.is_stopping() {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let now = background.clock.now();
            if now > looked_at + LATE {
                // This thread never waits for that long, so the machine was asleep.
                rested = now + SETTLE;
            }
            looked_at = now;
            if let Err(e) = poller.look_for_hosts(&shared) {
                log::error!("cannot tell which hosts to poll: {e}");
            }
            let (due, pause) = poller.take_due(now, poll_interval(&shared), rested);
            for name in due {
                let host = name.clone();
                let for_thread = Arc::clone(&shared);
                let started = thread::Builder::new()
                    .name("workpot-mrs-host".to_string())
                    .spawn_scoped(scope, move || poll_host(&for_thread, &host));
                if let Err(e) = started {
                    let failure = Failure::internal(format!("could not start a thread: {e}"));
                    let interval = failure_interval(&shared);
                    let ending = Ending::Failed(None, failure);
                    poller.end(&name, ending, background, interval);
                }
            }
            drop(shared);
            poller.alarm.wait(pause);
        }
    });
}

impl Failure {
    fn internal(message: String) -> Self {
        Self {
            kind: RemoteErrorKind::Failed,
            message,
        }
    }

    fn of(error: &WorkpotError) -> Self {
        match error {
            WorkpotError::Remote(e) => Self {
                kind: e.kind(),
                message: e.to_string(),
            },
            other => Self::internal(other.to_string()),
        }
    }
}

fn poll_host(shared: &Shared, name: &str) {
    let background = &shared.background;
    // Whatever happens, the host must not count as running for good.
    let ending = catch_unwind(AssertUnwindSafe(|| ask_host(shared, name))).unwrap_or_else(|_| {
        let message = "the poll ended unexpectedly; see the log of the service";
        Ending::Failed(None, Failure::internal(message.to_string()))
    });
    let interval = failure_interval(shared);
    let failed_host = match &ending {
        Ending::Failed(host, _) => host.clone(),
        _ => None,
    };
    background.mrs.end(name, ending, background, interval);
    if let Some(host) = failed_host {
        remember_wait(shared, name, &host);
    }
}

/// So that a restart does not end the wait.
fn remember_wait(shared: &Shared, name: &str, host: &RemoteHost) {
    let wait = shared
        .background
        .mrs
        .hosts()
        .get(name)
        .map(|poll| poll.failure_wait);
    let Some(wait) = wait.and_then(|wait| i64::try_from(wait.as_secs()).ok()) else {
        return;
    };
    let next = unix_now().saturating_add(wait);
    if let Err(e) = shared.state().plan_merge_request_attempt(host, next) {
        log::warn!("cannot remember when to poll {name} again: {e}");
    }
}

fn ask_host(shared: &Shared, name: &str) -> Ending {
    let background = &shared.background;
    // Whoever waits for the catalog would wait until the host has answered.
    while shared.is_state_awaited() {
        if background.is_stopping() {
            return Ending::Cancelled;
        }
        thread::sleep(GIVE_WAY);
    }
    // Stays so: an attempt that was told to end has not failed, even if nobody waits any more.
    let has_to_end = Cell::new(false);
    let wanted = || {
        if background.is_stopping() || shared.is_state_awaited() {
            has_to_end.set(true);
        }
        !has_to_end.get()
    };
    let state = shared.state();
    let host = match state.find_login(name, &wanted) {
        _ if !wanted() => return Ending::Cancelled,
        Ok(HostLogin::Found(host)) => host,
        Ok(login) => return Ending::NoLogin(login),
        Err(e) => return Ending::Failed(None, Failure::of(&e)),
    };
    log::debug!("polling merge requests of {name}");
    match state.refresh_merge_requests(&host, &wanted) {
        Ok(refresh) => {
            announce(shared, name, &refresh);
            match refresh.interruption {
                Some(e) if e.kind() == RemoteErrorKind::RateLimited => {
                    Ending::Failed(Some(host), Failure::of(&e.into()))
                }
                _ => Ending::Polled(host),
            }
        }
        Err(WorkpotError::Cancelled) => Ending::Cancelled,
        Err(e) => Ending::Failed(Some(host), Failure::of(&e)),
    }
}

/// The one place that sees what each poll has changed, `is_baseline` and `news` included. Runs on
/// the thread of the host, after everything is stored.
fn announce(shared: &Shared, host: &str, refresh: &HostRefresh) {
    for change in &refresh.changes {
        // For example one that had left the list before it was merged. Nobody can see that.
        if change.before.is_none() && change.after.is_none() {
            continue;
        }
        let key = change.merge_request.key();
        shared.events.publish(Event {
            merge_request: Some(EventMergeRequest {
                host: key.host,
                project: key.project,
                number: key.number,
                before: change.before.map(|status| status.as_str().to_string()),
                after: change.after.map(|status| status.as_str().to_string()),
            }),
            ..Event::new(event::MR_CHANGED)
        });
    }
    shared.background.notifications.tell(host, refresh);
}

#[cfg(test)]
mod tests;
