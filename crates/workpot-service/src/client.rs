mod calls;
mod event_stream;

pub use event_stream::EventStream;

use crate::error::SocketPathTooLong;
use crate::peer;
use crate::protocol::{
    Empty, ErrorBody, Hello, Outcome, PROTOCOL_VERSION, Request, Response, error_code, method,
};
use crate::socket::{self, check_path};
use crate::wire::{LineError, LineReader, write_all};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::io::{self, ErrorKind};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use thiserror::Error;

/// A healthy service answers `hello` and `shutdown` at once.
const QUICK_REPLY: Duration = Duration::from_secs(5);

/// Longer than a service takes to give up on running requests.
const STOP_TIMEOUT: Duration = Duration::from_secs(15);

const WRITE_STALL_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum ClientError {
    /// The socket is missing, or a crashed service left it behind.
    #[error("workpot service is not running (no answer on {0})")]
    NotRunning(PathBuf),

    #[error(transparent)]
    SocketPathTooLong(#[from] SocketPathTooLong),

    /// Somebody else listens where the service should be.
    #[error("{0} belongs to another user; set WORKPOT_SOCKET to a path in a private directory")]
    Untrusted(PathBuf),

    #[error(
        "not allowed to use the workpot service on {0}; if it was started with sudo, stop it with `sudo -E workpot serve --stop`"
    )]
    NotPermitted(PathBuf),

    #[error("could not talk to the workpot service")]
    Io(#[from] io::Error),

    #[error("workpot service did not answer in time")]
    TimedOut,

    #[error("workpot service closed the connection")]
    Disconnected,

    #[error("unexpected answer from the workpot service: {0}")]
    InvalidResponse(String),

    /// The service answered with an error; see [`error_code`].
    #[error("{}", .0.message)]
    Service(ErrorBody),
}

/// Blocking client. Runs one request at a time; connect again for a second one beside it.
///
/// The service disconnects clients that stay idle, so do not keep one around.
#[derive(Debug)]
pub struct Client {
    stream: UnixStream,
    lines: LineReader,
    last_id: u64,
}

impl Client {
    pub fn connect(socket: &Path) -> Result<Self, ClientError> {
        Self::connect_within(socket, socket::CONNECT_TIMEOUT)
    }

    fn connect_within(socket: &Path, timeout: Duration) -> Result<Self, ClientError> {
        check_path(socket)?;
        let stream = socket::connect(socket, timeout).map_err(|e| match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => {
                ClientError::NotRunning(socket.to_path_buf())
            }
            ErrorKind::PermissionDenied => ClientError::NotPermitted(socket.to_path_buf()),
            ErrorKind::TimedOut => ClientError::TimedOut,
            _ => ClientError::Io(e),
        })?;
        match peer::is_trusted(&stream) {
            Ok(true) => {}
            Ok(false) => return Err(ClientError::Untrusted(socket.to_path_buf())),
            // The service closed the connection already, because it is stopping.
            Err(e) if is_closed_by_peer(e.kind()) => return Err(ClientError::Disconnected),
            Err(e) => return Err(e.into()),
        }
        stream.set_nonblocking(true)?;
        Ok(Self::on(stream))
    }

    /// `stream` must be non-blocking.
    fn on(stream: UnixStream) -> Self {
        Self {
            stream,
            lines: LineReader::new(usize::MAX),
            last_id: 0,
        }
    }

    pub fn hello(&mut self) -> Result<Hello, ClientError> {
        self.hello_within(QUICK_REPLY)
    }

    /// Connect to a service that answers and speaks this protocol. `timeout` covers everything.
    pub fn greet(socket: &Path, timeout: Duration) -> Result<(Self, Hello), ClientError> {
        let deadline = Instant::now() + timeout;
        let mut client = Self::connect_within(socket, timeout)?;
        let hello = client.hello_within(deadline.saturating_duration_since(Instant::now()))?;
        Ok((client, hello))
    }

    fn hello_within(&mut self, timeout: Duration) -> Result<Hello, ClientError> {
        self.call(method::HELLO, &Empty {}, PROTOCOL_VERSION, Some(timeout))
    }

    /// Stop the service and wait until it has released its database.
    ///
    /// Also stops a service of another version: replacing that one is why people run this.
    pub fn shut_down(mut self) -> Result<(), ClientError> {
        match self.request_shutdown(PROTOCOL_VERSION) {
            Err(ClientError::Service(ErrorBody {
                code,
                protocol: Some(spoken),
                ..
            })) if code == error_code::UNSUPPORTED_PROTOCOL => self.request_shutdown(spoken)?,
            requested => requested?,
        }
        self.wait_until_closed(STOP_TIMEOUT)
    }

    fn request_shutdown(&mut self, protocol: u32) -> Result<(), ClientError> {
        self.call(method::SHUTDOWN, &Empty {}, protocol, Some(QUICK_REPLY))
            .map(|_: Value| ())
    }

    /// Without a time limit: a sync, a clone or waiting for one can take minutes.
    fn request<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &impl Serialize,
    ) -> Result<T, ClientError> {
        self.call(method, params, PROTOCOL_VERSION, None)
    }

    /// The service closes the connection that asked for the shutdown last of all.
    fn wait_until_closed(&mut self, timeout: Duration) -> Result<(), ClientError> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next_line(Some(left)) {
                Ok(_) => {}
                Err(ClientError::Disconnected) => return Ok(()),
                Err(e) => return Err(e),
            }
        }
    }

    fn call<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &impl Serialize,
        protocol: u32,
        timeout: Option<Duration>,
    ) -> Result<T, ClientError> {
        self.last_id += 1;
        let id = self.last_id;
        self.send(&Request {
            protocol,
            id,
            method,
            params,
        })?;
        let result = self.receive(id, timeout)?;
        serde_json::from_value(result).map_err(invalid_response)
    }

    fn next_line(&mut self, timeout: Option<Duration>) -> Result<Vec<u8>, ClientError> {
        self.lines
            .next_line(&self.stream, timeout)?
            .ok_or(ClientError::Disconnected)
    }

    fn receive(&mut self, id: u64, timeout: Option<Duration>) -> Result<Value, ClientError> {
        let line = self.next_line(timeout)?;
        let response: Response = serde_json::from_slice(&line).map_err(invalid_response)?;
        match response.outcome {
            // Without an id when the service refused the connection or could not read the id.
            Outcome::Error(error) if response.id.is_none_or(|answered| answered == id) => {
                Err(ClientError::Service(error))
            }
            Outcome::Result(result) if response.id == Some(id) => Ok(result),
            _ => Err(ClientError::InvalidResponse(format!(
                "answer to request {:?} instead of {id}",
                response.id
            ))),
        }
    }

    fn send(&self, request: &Request<impl Serialize>) -> Result<(), ClientError> {
        let mut line = serde_json::to_vec(request).map_err(io::Error::from)?;
        line.push(b'\n');
        match write_all(&self.stream, &line, WRITE_STALL_TIMEOUT) {
            // The service may have said why before it closed; reading comes next.
            Err(e) if is_closed_by_peer(e.kind()) => Ok(()),
            sent => Ok(sent?),
        }
    }
}

fn is_closed_by_peer(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::BrokenPipe | ErrorKind::ConnectionReset | ErrorKind::NotConnected
    )
}

fn invalid_response(error: serde_json::Error) -> ClientError {
    ClientError::InvalidResponse(error.to_string())
}

impl From<LineError> for ClientError {
    fn from(error: LineError) -> Self {
        match error {
            LineError::Truncated => Self::Disconnected,
            LineError::Io(e) => match e.kind() {
                ErrorKind::TimedOut => Self::TimedOut,
                kind if is_closed_by_peer(kind) => Self::Disconnected,
                _ => Self::Io(e),
            },
            LineError::TooLong(_) => Self::InvalidResponse(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    /// Root may connect to any socket, so this fails when it runs the tests.
    #[test]
    fn a_socket_that_this_user_may_not_open_is_told_apart() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("s.sock");
        let _listener = UnixListener::bind(&path).expect("bind");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("chmod");

        let refused = Client::connect(&path);

        assert!(
            matches!(&refused, Err(ClientError::NotPermitted(socket)) if *socket == path),
            "{refused:?}"
        );
    }

    /// A client and the other end of its connection.
    fn pair() -> (Client, UnixStream) {
        let (stream, service) = UnixStream::pair().expect("pair");
        stream.set_nonblocking(true).expect("nonblocking");
        (Client::on(stream), service)
    }

    fn hello_answered_with(answer: &str) -> ClientError {
        let (mut client, mut service) = pair();
        service.write_all(answer.as_bytes()).expect("write");
        drop(service);
        client.hello().expect_err("not a valid answer")
    }

    #[test]
    fn a_service_that_hangs_is_a_timeout() {
        let (mut client, _service) = pair();
        let timeout = Some(Duration::from_millis(50));
        let result = client.call::<Value>(method::HELLO, &Empty {}, PROTOCOL_VERSION, timeout);
        assert!(matches!(result, Err(ClientError::TimedOut)), "{result:?}");
    }

    #[test]
    fn a_service_that_goes_away_is_a_disconnect() {
        for answer in ["", r#"{"id":1,"#] {
            let error = hello_answered_with(answer);
            assert!(matches!(error, ClientError::Disconnected), "{error:?}");
        }
    }

    #[test]
    fn answers_that_do_not_fit_the_request_are_refused() {
        for answer in [
            "not json\n",
            "{\"id\":1}\n",
            "{\"id\":2,\"result\":{}}\n",
            "{\"id\":1,\"result\":{\"pid\":\"text\"}}\n",
        ] {
            let error = hello_answered_with(answer);
            assert!(
                matches!(error, ClientError::InvalidResponse(_)),
                "{answer}: {error:?}"
            );
        }
    }

    #[test]
    fn an_error_without_an_id_answers_the_request() {
        let error = hello_answered_with(
            "{\"id\":null,\"error\":{\"code\":\"too_many_connections\",\"message\":\"full\"}}\n",
        );
        assert_eq!(error.to_string(), "full");
    }

    /// The service may send the first events together with the answer.
    #[test]
    fn what_comes_together_with_an_answer_is_kept() {
        let (client, mut service) = pair();
        let event = |seq: u64| format!("{{\"event\":\"repo.changed\",\"seq\":{seq},\"time\":0}}");
        let together = format!(
            "{{\"id\":1,\"result\":{{\"seq\":4}}}}\n{}\n{}",
            event(5),
            event(6)
        );
        service.write_all(together.as_bytes()).expect("write");

        let mut stream = client.subscribe().expect("subscribe");

        assert_eq!(stream.first_seq(), 4);
        let short = Duration::from_millis(20);
        assert_eq!(stream.next_event(short).expect("event").seq, 5);
        let unfinished = stream.next_event(short);
        assert!(
            matches!(unfinished, Err(ClientError::TimedOut)),
            "{unfinished:?}"
        );
        service.write_all(b"\n").expect("write");
        assert_eq!(stream.next_event(short).expect("event").seq, 6);
    }

    #[test]
    fn events_of_a_newer_service_can_be_read() {
        let (client, mut service) = pair();
        service
            .write_all(
                b"{\"id\":1,\"result\":{\"seq\":0,\"more\":1}}\n\
                  {\"event\":\"mr.changed\",\"seq\":1,\"time\":0,\"path\":null,\"status\":{\"new\":\"ready\"}}\n",
            )
            .expect("write");

        let mut stream = client.subscribe().expect("subscribe");

        let event = stream.next_event(QUICK_REPLY).expect("event");
        assert_eq!((event.event.as_str(), event.seq), ("mr.changed", 1));
    }
}
