use crate::methods;
use crate::protocol::{
    ErrorBody, IncomingRequest, MAX_REQUEST_BYTES, Outcome, Response, error_code, method,
    parse_request,
};
use crate::server::Shared;
use crate::wire::{LineError, LineReader, write_all};
use std::collections::HashMap;
use std::io::{self, Write};
use std::net::Shutdown as Direction;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// The open connections, so that a stopping service can reach their blocked threads.
#[derive(Default)]
pub(crate) struct Connections {
    registry: Mutex<Registry>,
    closed: Condvar,
}

#[derive(Default)]
struct Registry {
    next_key: u64,
    streams: HashMap<u64, Arc<UnixStream>>,
}

impl Connections {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the key for [`Self::remove`], or `None` when `max` connections are open.
    fn add(&self, stream: &Arc<UnixStream>, max: usize) -> Option<u64> {
        let mut registry = self.registry();
        if registry.streams.len() >= max {
            return None;
        }
        let key = registry.next_key;
        registry.next_key += 1;
        registry.streams.insert(key, Arc::clone(stream));
        Some(key)
    }

    fn remove(&self, key: u64) {
        self.registry().streams.remove(&key);
        self.closed.notify_all();
    }

    /// `Read` ends the wait for the next request and still lets a response out; `Write` then
    /// also ends the wait for a client that does not read its response.
    pub(crate) fn shut_down_all(&self, direction: Direction) {
        for stream in self.registry().streams.values() {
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
                !registry.streams.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        registry.streams.is_empty()
    }
}

/// One client. Removes itself from [`Connections`] when dropped, also after a panic.
pub(crate) struct Connection {
    shared: Arc<Shared>,
    stream: Arc<UnixStream>,
    key: u64,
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
        let Some(key) = shared.connections.add(&stream, max) else {
            log::warn!("refused a client: {max} connections are open");
            let error = ErrorBody::new(
                error_code::TOO_MANY_CONNECTIONS,
                format!("the service already has {max} connections"),
            );
            // No waiting here: this runs on the thread that accepts clients.
            log_send_failure(send(&stream, None, Outcome::Error(error), Duration::ZERO));
            return None;
        };
        Some(Self {
            shared: Arc::clone(shared),
            stream,
            key,
        })
    }

    /// Answer requests one by one until the client leaves, misbehaves or the service stops.
    pub(crate) fn serve(self) {
        let mut lines = LineReader::new(&self.stream, MAX_REQUEST_BYTES);
        while !self.shared.is_stopping() {
            let next = match lines.next_line(Some(self.shared.limits.request_timeout)) {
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
        let sent = self.run(&request);
        if request.method == method::SHUTDOWN {
            // Also when the client did not wait for the answer.
            return Next::StopService;
        }
        sent
    }

    fn run(&self, request: &IncomingRequest<'_>) -> Next {
        let outcome = match methods::call(&self.shared, request, &|| is_open(&self.stream)) {
            Ok(result) => Outcome::Result(result),
            Err(error) => Outcome::Error(error),
        };
        self.send(Some(request.id), outcome)
    }

    fn refuse_line(&self, error: &LineError) -> Next {
        log::debug!("disconnecting a client: {error}");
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

/// Whether the client can still receive an answer. One that only ended its input can.
fn is_open(mut stream: &UnixStream) -> bool {
    // Sends nothing, but fails once the other end is closed.
    match stream.write(&[]) {
        Ok(sent) => sent == 0,
        Err(e) => e.kind() == io::ErrorKind::WouldBlock,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn pair() -> (UnixStream, UnixStream) {
        let (service, client) = UnixStream::pair().expect("pair");
        service.set_nonblocking(true).expect("nonblocking");
        (service, client)
    }

    #[test]
    fn only_a_client_that_closed_its_end_is_gone() {
        let (service, client) = pair();
        assert!(is_open(&service));

        while (&service).write(&[0; 4096]).is_ok() {}
        assert!(is_open(&service), "does not read, but is there");

        client.shutdown(Direction::Write).expect("end of input");
        assert!(is_open(&service), "still waits for the answer");

        drop(client);
        assert!(!is_open(&service));
    }
}
