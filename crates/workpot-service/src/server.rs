use crate::connection::Connection;
use crate::connections::Connections;
use crate::error::{ServiceError, io_error};
use crate::events::Events;
use crate::lock::ServiceLock;
use crate::protocol::ErrorBody;
use crate::scheduler::{Background, Threads};
use crate::shutdown::Shutdown;
use crate::socket::ServiceSocket;
use crate::turns::Turns;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use std::io::ErrorKind;
use std::net::Shutdown as Direction;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{
    Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use workpot_core::AppState;
use workpot_core::infra::desktop::Notifier;

/// Pause after a failed `accept`, so that running out of file descriptors is not a busy loop.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// How long new requests are held back so that the short running ones can end.
const STATE_HOLD: Duration = Duration::from_millis(50);

/// How long new requests pass again when a long one, such as a clone, still runs.
const STATE_PASS: Duration = Duration::from_millis(250);

/// Pause between two attempts to get the catalog without any other request.
const STATE_RETRY: Duration = Duration::from_millis(1);

/// How long connections get to notice that they were cut off, after the shutdown grace.
const CUT_OFF_WAIT: Duration = Duration::from_secs(1);

/// Bounds on what one client can hold on to.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Time to deliver one complete request line, counted from the previous response. A client
    /// that sends nothing, or half a line, is disconnected after this.
    pub request_timeout: Duration,
    /// Time without progress while a client does not read its response.
    pub write_stall_timeout: Duration,
    /// Time for running requests to finish when the service stops.
    pub shutdown_grace: Duration,
    /// Each connection costs a thread and a file descriptor; launchd allows 256 descriptors.
    pub max_connections: usize,
    /// Connections that get events. They do not count as [`Self::max_connections`].
    pub max_subscribers: usize,
    /// Memory for the events that one subscriber has not read yet. Beyond that it loses them.
    pub event_queue_bytes: usize,
    /// How long a subscriber hears nothing when nothing happens. A heartbeat also finds out
    /// whether the client is still there.
    pub heartbeat_interval: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            request_timeout: Duration::from_secs(30),
            write_stall_timeout: Duration::from_secs(30),
            shutdown_grace: Duration::from_secs(5),
            max_connections: 64,
            max_subscribers: 16,
            event_queue_bytes: 1024 * 1024,
            heartbeat_interval: Duration::from_secs(30),
        }
    }
}

/// What every connection thread shares.
///
/// The last three fields are dropped in this order once the last thread is gone: close the
/// database, let another service take over, then tell whoever asked for the shutdown.
pub(crate) struct Shared {
    pub(crate) limits: Limits,
    pub(crate) started_at: i64,
    shutdown: Arc<Shutdown>,
    pub(crate) connections: Connections,
    pub(crate) events: Arc<Events>,
    pub(crate) turns: Turns,
    pub(crate) background: Arc<Background>,
    stopping: AtomicBool,
    state: RwLock<AppState>,
    /// Whoever takes it holds back new users of `state`.
    state_gate: Mutex<()>,
    /// How many wait in [`Self::state_mut`].
    state_awaited: AtomicUsize,
    /// Without one, the user is told nothing.
    pub(crate) notifier: Option<Arc<dyn Notifier>>,
    _lock: ServiceLock,
    shutdown_requesters: Mutex<Vec<Arc<UnixStream>>>,
}

impl Shared {
    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    /// The catalog, for one request. Not before a turn of [`Self::turns`]: whoever has the turn
    /// may be waiting for [`Self::state_mut`].
    pub(crate) fn state(&self) -> RwLockReadGuard<'_, AppState> {
        drop(self.close_state_gate());
        self.state.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// The catalog without any other request. Waits for the running ones, unless the service
    /// stops or this is not `wanted` any more.
    pub(crate) fn state_mut(
        &self,
        wanted: &dyn Fn() -> bool,
    ) -> Result<RwLockWriteGuard<'_, AppState>, ErrorBody> {
        self.state_awaited.fetch_add(1, Ordering::SeqCst);
        let _awaited = Awaited(&self.state_awaited);
        // Not `write`: that holds back others until the last request ends, and a clone can take
        // minutes. Without ever holding them back, a stream of short requests would win forever.
        // Requests longer than `STATE_HOLD` that keep overlapping still would.
        loop {
            let gate = self.close_state_gate();
            let hold_until = Instant::now() + STATE_HOLD;
            while Instant::now() < hold_until {
                match self.state.try_write() {
                    Ok(state) => return Ok(state),
                    Err(TryLockError::Poisoned(state)) => return Ok(state.into_inner()),
                    Err(TryLockError::WouldBlock) => thread::sleep(STATE_RETRY),
                }
            }
            drop(gate);
            if self.is_stopping() {
                return Err(ErrorBody::stopping());
            }
            if !wanted() {
                return Err(ErrorBody::cancelled());
            }
            thread::sleep(STATE_PASS);
        }
    }

    /// Whether a request waits for all others to end. Long work that nobody waits for makes way.
    pub(crate) fn is_state_awaited(&self) -> bool {
        self.state_awaited.load(Ordering::SeqCst) > 0
    }

    fn close_state_gate(&self) -> MutexGuard<'_, ()> {
        self.state_gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Keep `requester` connected until the service has stopped, so that it can wait for that.
    pub(crate) fn stop_for(&self, requester: Arc<UnixStream>) {
        self.shutdown_requesters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(requester);
        self.shutdown.trigger();
    }
}

/// Counts down when dropped.
struct Awaited<'a>(&'a AtomicUsize);

impl Drop for Awaited<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A service that listens on its socket. One thread accepts; each connection has its own.
pub struct Server {
    socket: ServiceSocket,
    shared: Shared,
}

impl Server {
    /// Listen on `socket_path`. Clients can connect from here on; [`Self::run`] answers them.
    pub fn bind(
        socket_path: &Path,
        state: AppState,
        lock: ServiceLock,
        shutdown: Arc<Shutdown>,
    ) -> Result<Self, ServiceError> {
        Self::bind_with(
            socket_path,
            state,
            lock,
            shutdown,
            Background::of_this_system(),
        )
    }

    pub(crate) fn bind_with(
        socket_path: &Path,
        state: AppState,
        lock: ServiceLock,
        shutdown: Arc<Shutdown>,
        background: Arc<Background>,
    ) -> Result<Self, ServiceError> {
        let events = Arc::new(Events::default());
        let listeners = (Arc::clone(&events), Arc::clone(&background));
        let state = state.with_change_listener(Arc::new(move |change| {
            let (events, background) = &listeners;
            background.note_change(&change);
            events.publish_change(change);
        }));
        Ok(Self {
            socket: ServiceSocket::bind(socket_path)?,
            shared: Shared {
                limits: Limits::default(),
                started_at: unix_now(),
                shutdown,
                connections: Connections::default(),
                turns: Turns::new(Arc::clone(&events)),
                background,
                events,
                stopping: AtomicBool::new(false),
                state: RwLock::new(state),
                state_gate: Mutex::new(()),
                state_awaited: AtomicUsize::new(0),
                notifier: None,
                _lock: lock,
                shutdown_requesters: Mutex::default(),
            },
        })
    }

    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.shared.limits = limits;
        self
    }

    /// Tell the user about their MRs. Without this, a server never does, so a test cannot reach a
    /// real desktop by accident.
    pub fn with_notifier(mut self, notifier: Arc<dyn Notifier>) -> Self {
        self.shared.notifier = Some(notifier);
        self
    }

    /// Serve until the [`Shutdown`] is triggered. The socket and the lock are gone on return,
    /// unless a request outlived the grace period; that one ends with the process.
    pub fn run(self) -> Result<(), ServiceError> {
        let Self { socket, shared } = self;
        let shared = Arc::new(shared);
        let mut workers = Vec::new();
        let threads = Background::start(&shared);

        let result = accept_until_shutdown(&shared, &socket, &mut workers);

        log::info!("stopping");
        // First, so that new clients see that no service runs instead of waiting for this one.
        drop(socket);
        drain(&shared, workers, threads);
        result
    }
}

fn accept_until_shutdown(
    shared: &Arc<Shared>,
    socket: &ServiceSocket,
    workers: &mut Vec<JoinHandle<()>>,
) -> Result<(), ServiceError> {
    let listener = socket.listener();
    while wait_for_client(&shared.shutdown, listener)? {
        match listener.accept() {
            Ok((stream, _)) => {
                workers.retain(|worker| !worker.is_finished());
                workers.extend(start_worker(shared, stream));
            }
            Err(e) if is_transient(e.kind()) => {}
            Err(e) => {
                log::error!("could not accept a connection: {e}");
                thread::sleep(ACCEPT_RETRY);
            }
        }
    }
    Ok(())
}

/// Returns `false` once the shutdown is triggered.
fn wait_for_client(shutdown: &Shutdown, listener: &UnixListener) -> Result<bool, ServiceError> {
    loop {
        let mut fds = [shutdown.poll_fd(), PollFd::new(listener, PollFlags::IN)];
        match poll(&mut fds, None) {
            Ok(_) => return Ok(fds[0].revents().is_empty()),
            Err(Errno::INTR) => {}
            Err(e) => return Err(io_error("could not wait for clients")(e.into())),
        }
    }
}

/// The client gave up between `poll` and `accept`, or a signal arrived.
fn is_transient(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::WouldBlock | ErrorKind::ConnectionAborted | ErrorKind::Interrupted
    )
}

fn start_worker(shared: &Arc<Shared>, stream: UnixStream) -> Option<JoinHandle<()>> {
    // macOS copies the listener's non-blocking flag to the new socket, Linux does not.
    if let Err(e) = stream.set_nonblocking(true) {
        log::warn!("could not set up a connection: {e}");
        return None;
    }
    let connection = Connection::open(shared, stream)?;
    thread::Builder::new()
        .name("workpot-connection".to_string())
        .spawn(move || connection.serve())
        .inspect_err(|e| log::error!("could not start a connection thread: {e}"))
        .ok()
}

/// Let running requests finish, disconnect idle clients and subscribers, and wait for the threads.
fn drain(shared: &Shared, workers: Vec<JoinHandle<()>>, threads: Threads) {
    let deadline = Instant::now() + shared.limits.shutdown_grace;
    shared.stopping.store(true, Ordering::SeqCst);
    let connections = &shared.connections;

    // Before the turns, or a sync would try to get another one.
    shared.background.stop();
    shared.turns.close();
    shared.events.close();
    connections.shut_down_all(Direction::Read);
    if !connections.wait_until_closed(shared.limits.shutdown_grace) {
        log::warn!("disconnecting clients that did not finish in time");
        // Not `Both`: macOS refuses that on a socket whose read side is shut down already.
        connections.shut_down_all(Direction::Write);
        if !connections.wait_until_closed(CUT_OFF_WAIT) {
            log::warn!("abandoning requests that are still running");
            return;
        }
    }
    let left = deadline.saturating_duration_since(Instant::now());
    if !shared.background.join(threads, left.max(CUT_OFF_WAIT)) {
        log::warn!(
            "abandoning a sync, a poll, a look at a repo or a notification that is still running"
        );
    }
    for worker in workers {
        if worker.join().is_err() {
            log::error!("a connection thread panicked");
        }
    }
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::Client;
    use std::fs;

    /// Nobody tells the service that a client is gone; it finds out by sending a heartbeat.
    #[test]
    fn subscriber_that_left_is_cleaned_up() {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        let path = |name: &str| directory.path().join(name);
        fs::write(path("config.toml"), "").expect("config");
        let state = AppState::open_with_paths(path("config.toml"), path("s.db")).expect("state");
        let lock = ServiceLock::try_acquire(&path("s.lock")).expect("lock");
        let shutdown = Arc::new(Shutdown::new().expect("shutdown"));
        let stop = Arc::clone(&shutdown);
        let server = Server::bind(&path("s.sock"), state, lock.expect("free"), shutdown)
            .expect("bind")
            .with_limits(Limits {
                heartbeat_interval: Duration::from_millis(20),
                ..Limits::default()
            });
        let Server { socket, shared } = server;
        let shared = Arc::new(shared);
        thread::scope(|scope| {
            let accepting = scope.spawn(|| {
                let mut workers = Vec::new();
                accept_until_shutdown(&shared, &socket, &mut workers).expect("accept");
                workers
            });
            let client = Client::connect(&path("s.sock")).expect("connect");
            let stream = client.subscribe().expect("subscribe");
            let is_gone_after = |millis| {
                let limit = Duration::from_millis(millis);
                shared.connections.wait_until_closed(limit)
            };
            let was_gone = is_gone_after(100);
            drop(stream);
            let is_gone = is_gone_after(20_000);

            // Before the assertions, or a failing one would wait for the threads forever.
            stop.trigger();
            assert!(!was_gone, "closed while the client was there");
            assert!(is_gone, "still there");
            for worker in accepting.join().expect("accepting") {
                worker.join().expect("connection thread");
            }
        });
    }
}
