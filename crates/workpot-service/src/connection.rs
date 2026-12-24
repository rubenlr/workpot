use crate::events::{self, Subscription, is_open, to_line};
use crate::methods;
use crate::protocol::{
    Empty, ErrorBody, Event, IncomingRequest, MAX_REQUEST_BYTES, Outcome, Response, Subscribed,
    error_code, event, method, parse_request,
};
use crate::server::Shared;
use crate::wire::{LineError, LineReader, write_all};
use std::collections::HashMap;
use std::io;
use std::net::Shutdown as Direction;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Connections beyond the limit that may still stop the service. Without them, clients that only
/// stay connected could keep the user from stopping it.
const SPARE_CONNECTIONS: usize = 4;

/// How long a spare connection may take to say what it wants, so that the next one can come.
const SPARE_REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

/// The open connections, so that a stopping service can reach their blocked threads.
#[derive(Default)]
pub(crate) struct Connections {
    registry: Mutex<Registry>,
    closed: Condvar,
}

#[derive(Default)]
struct Registry {
    next_key: u64,
    open: HashMap<u64, (Arc<UnixStream>, Place)>,
}

/// What a connection counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Ordinary,
    /// Beyond the limit; see [`SPARE_CONNECTIONS`].
    Spare,
    /// Has a limit of its own in [`events::Events`].
    Subscriber,
}

impl Registry {
    fn count(&self, place: Place) -> usize {
        self.open.values().filter(|(_, own)| *own == place).count()
    }
}

impl Connections {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the key for [`Self::remove`], or `None` when `max` connections are open and the
    /// spare ones too.
    fn add(&self, stream: &Arc<UnixStream>, max: usize) -> Option<(u64, Place)> {
        let mut registry = self.registry();
        let place = if registry.count(Place::Ordinary) < max {
            Place::Ordinary
        } else if registry.count(Place::Spare) < SPARE_CONNECTIONS {
            Place::Spare
        } else {
            return None;
        };
        let key = registry.next_key;
        registry.next_key += 1;
        registry.open.insert(key, (Arc::clone(stream), place));
        Some((key, place))
    }

    /// Its place becomes free for others.
    fn count_as_subscriber(&self, key: u64) {
        if let Some((_, place)) = self.registry().open.get_mut(&key) {
            *place = Place::Subscriber;
        }
    }

    fn remove(&self, key: u64) {
        self.registry().open.remove(&key);
        self.closed.notify_all();
    }

    /// `Read` ends the wait for the next request and still lets a response out; `Write` then
    /// also ends the wait for a client that does not read its response.
    pub(crate) fn shut_down_all(&self, direction: Direction) {
        for (stream, _) in self.registry().open.values() {
            // The client may have disconnected by itself.
            if let Err(e) = stream.shutdown(direction) {
                log::debug!("could not shut down a connection: {e}");
            }
        }
    }

    /// Returns `false` when connections are still open after `timeout`.
    pub(crate) fn wait_until_closed(&self, timeout: Duration) -> bool {
        let (registry, _) = self
            .closed
            .wait_timeout_while(self.registry(), timeout, |registry| {
                !registry.open.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        registry.open.is_empty()
    }
}

/// One client. Removes itself from [`Connections`] when dropped, also after a panic.
pub(crate) struct Connection {
    shared: Arc<Shared>,
    stream: Arc<UnixStream>,
    key: u64,
    is_spare: bool,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.shared.connections.remove(self.key);
    }
}

enum Next {
    Continue,
    Disconnect,
    StopService,
}

impl Connection {
    /// `stream` must be non-blocking. Turns the client away when too many are connected.
    pub(crate) fn open(shared: &Arc<Shared>, stream: UnixStream) -> Option<Self> {
        let stream = Arc::new(stream);
        let max = shared.limits.max_connections;
        let Some((key, place)) = shared.connections.add(&stream, max) else {
            log::warn!("refused a client: {max} connections are open");
            // No waiting here: this runs on the thread that accepts clients.
            let refusal = Outcome::Error(too_many_connections(max));
            log_send_failure(send(&stream, None, refusal, Duration::ZERO));
            return None;
        };
        Some(Self {
            shared: Arc::clone(shared),
            stream,
            key,
            is_spare: place == Place::Spare,
        })
    }

    /// Answer requests one by one until the client leaves, misbehaves or the service stops.
    pub(crate) fn serve(self) {
        let mut lines = LineReader::new(MAX_REQUEST_BYTES);
        let mut timeout = self.shared.limits.request_timeout;
        if self.is_spare {
            timeout = timeout.min(SPARE_REQUEST_TIMEOUT);
        }
        while !self.shared.is_stopping() {
            let next = match lines.next_line(&self.stream, Some(timeout)) {
                Ok(Some(line)) => self.answer(&line),
                Ok(None) => return,
                Err(e) => self.refuse_line(&e),
            };
            match next {
                Next::Continue => {}
                Next::Disconnect => return,
                Next::StopService => {
                    log::info!("shutdown requested by a client");
                    self.shared.stop_for(Arc::clone(&self.stream));
                    return;
                }
            }
        }
    }

    fn answer(&self, line: &[u8]) -> Next {
        let request = match parse_request(line) {
            Ok(request) => request,
            Err(refusal) => {
                let malformed = refusal.error.code == error_code::MALFORMED_REQUEST;
                let sent = self.send(refusal.id, Outcome::Error(refusal.error));
                return if malformed { Next::Disconnect } else { sent };
            }
        };
        match request.method.as_str() {
            method::SHUTDOWN => {
                self.run(&request);
                // Also when the client did not wait for the answer.
                Next::StopService
            }
            _ if self.is_spare => self.refuse_as_spare(Some(request.id)),
            method::EVENTS_SUBSCRIBE => self.stream_events(&request),
            _ => self.run(&request),
        }
    }

    fn run(&self, request: &IncomingRequest<'_>) -> Next {
        let outcome = match methods::call(&self.shared, request, &|| is_open(&self.stream)) {
            Ok(result) => Outcome::Result(result),
            Err(error) => Outcome::Error(error),
        };
        self.send(Some(request.id), outcome)
    }

    fn refuse_as_spare(&self, id: Option<u64>) -> Next {
        let max = self.shared.limits.max_connections;
        log::warn!("refused a client: {max} connections are open");
        self.send(id, Outcome::Error(too_many_connections(max)));
        Next::Disconnect
    }

    /// Answer the request, then send events until the client leaves or the service stops.
    fn stream_events(&self, request: &IncomingRequest<'_>) -> Next {
        let subscription = match self.subscribe(request) {
            Ok(subscription) => subscription,
            Err(error) => {
                log::warn!("{} failed: {}", method::EVENTS_SUBSCRIBE, error.message);
                return self.send(Some(request.id), Outcome::Error(error));
            }
        };
        self.shared.connections.count_as_subscriber(self.key);
        if let Err(e) = self.send_events(request.id, &subscription) {
            log::debug!("a subscriber is gone: {e}");
        }
        Next::Disconnect
    }

    fn subscribe(&self, request: &IncomingRequest<'_>) -> Result<Subscription, ErrorBody> {
        let Empty {} = request.params()?;
        let limits = &self.shared.limits;
        self.shared.events.subscribe(
            &self.stream,
            limits.max_subscribers,
            limits.event_queue_bytes,
        )
    }

    fn send_events(&self, id: u64, subscription: &Subscription) -> io::Result<()> {
        let limits = &self.shared.limits;
        let mut last_seq = subscription.seq;
        let accepted = serde_json::to_value(Subscribed { seq: last_seq })?;
        let stall_timeout = limits.write_stall_timeout;
        send(
            &self.stream,
            Some(id),
            Outcome::Result(accepted),
            stall_timeout,
        )?;
        loop {
            let line = match subscription.next(limits.heartbeat_interval) {
                events::Next::Send { line, seq } => {
                    last_seq = seq;
                    line
                }
                events::Next::Idle => to_line(Event::new(event::HEARTBEAT), last_seq)
                    .ok_or(io::ErrorKind::InvalidData)?,
                events::Next::Closed => return Ok(()),
            };
            write_all(&self.stream, &line, stall_timeout)?;
        }
    }

    fn refuse_line(&self, error: &LineError) -> Next {
        log::debug!("disconnecting a client: {error}");
        if self.is_spare && matches!(error, LineError::Io(e) if e.kind() == io::ErrorKind::TimedOut)
        {
            return self.refuse_as_spare(None);
        }
        let code = match error {
            LineError::TooLong(_) => error_code::REQUEST_TOO_LARGE,
            LineError::Truncated => error_code::MALFORMED_REQUEST,
            LineError::Io(_) => return Next::Disconnect,
        };
        self.send(
            None,
            Outcome::Error(ErrorBody::new(code, error.to_string())),
        );
        Next::Disconnect
    }

    fn send(&self, id: Option<u64>, outcome: Outcome) -> Next {
        let stall_timeout = self.shared.limits.write_stall_timeout;
        if log_send_failure(send(&self.stream, id, outcome, stall_timeout)) {
            Next::Continue
        } else {
            Next::Disconnect
        }
    }
}

fn send(
    stream: &UnixStream,
    id: Option<u64>,
    outcome: Outcome,
    stall_timeout: Duration,
) -> io::Result<()> {
    let mut line = serde_json::to_vec(&Response { id, outcome })?;
    line.push(b'\n');
    write_all(stream, &line, stall_timeout)
}

fn too_many_connections(max: usize) -> ErrorBody {
    ErrorBody::new(
        error_code::TOO_MANY_CONNECTIONS,
        format!("the service already has {max} connections"),
    )
}

/// Returns whether the response was sent. A client that does not wait for it is not an error.
fn log_send_failure(sent: io::Result<()>) -> bool {
    match sent {
        Ok(()) => true,
        Err(e) => {
            log::debug!("could not send a response: {e}");
            false
        }
    }
}
