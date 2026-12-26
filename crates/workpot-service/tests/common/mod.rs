//! A service in this process, with a catalog of its own.

// Every test file compiles this module and none uses all of it.
#![allow(dead_code)]

use serde_json::Value;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tempfile::TempDir;
use workpot_core::AppState;
use workpot_core::infra::git::prepare_git_command;
use workpot_service::{Client, Limits, Server, ServiceError, ServiceLock, Shutdown};

/// Far more than anything here takes; reached only when something hangs.
pub const HANG: Duration = Duration::from_secs(20);

/// A catalog of its own under `/tmp`, because macOS temp paths are too long for a socket.
pub struct Workspace {
    pub directory: TempDir,
}

impl Workspace {
    pub fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        // A config, so that opening the state does not look at the real home directory. The service
        // must not run the real `gh` and `glab` to look for logins.
        let config = "[merge_requests]\npoll_seconds = 0\n";
        fs::write(directory.path().join("config.toml"), config).expect("config");
        Self { directory }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    pub fn socket(&self) -> PathBuf {
        self.path("workpot.sock")
    }

    pub fn try_lock(&self) -> Option<ServiceLock> {
        ServiceLock::try_acquire(&self.path("workpot.lock")).expect("lock")
    }

    pub fn open_state(&self) -> AppState {
        AppState::open_with_paths(self.path("config.toml"), self.path("workpot.db")).expect("state")
    }

    pub fn bind(&self, shutdown: &Arc<Shutdown>) -> Result<Server, ServiceError> {
        self.bind_state(self.open_state(), shutdown)
    }

    fn bind_state(
        &self,
        state: AppState,
        shutdown: &Arc<Shutdown>,
    ) -> Result<Server, ServiceError> {
        let lock = self.try_lock().expect("lock is free");
        Server::bind(&self.socket(), state, lock, Arc::clone(shutdown))
    }

    pub fn start(&self) -> Service {
        self.start_with(Limits::default())
    }

    pub fn start_with(&self, limits: Limits) -> Service {
        self.serve(self.open_state(), limits)
    }

    pub fn serve(&self, state: AppState, limits: Limits) -> Service {
        self.serve_with(state, |server| server.with_limits(limits))
    }

    pub fn serve_with(&self, state: AppState, set_up: impl FnOnce(Server) -> Server) -> Service {
        let shutdown = Arc::new(Shutdown::new().expect("shutdown"));
        let server = set_up(self.bind_state(state, &shutdown).expect("bind"));
        Service {
            socket: self.socket(),
            shutdown,
            thread: Some(thread::spawn(move || server.run())),
        }
    }
}

/// A running service. Stops when dropped, so that a failing test leaves nothing behind.
pub struct Service {
    socket: PathBuf,
    shutdown: Arc<Shutdown>,
    thread: Option<JoinHandle<Result<(), ServiceError>>>,
}

impl Service {
    pub fn client(&self) -> Client {
        Client::connect(&self.socket).expect("connect")
    }

    pub fn raw(&self) -> RawClient {
        RawClient::connect(&self.socket)
    }

    pub fn stop(mut self) {
        self.shutdown.trigger();
        self.join();
    }

    pub fn join(&mut self) {
        if let Some(thread) = self.thread.take() {
            thread.join().expect("server thread").expect("clean stop");
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.shutdown.trigger();
        if let Some(thread) = self.thread.take() {
            let _joined = thread.join();
        }
    }
}

/// Writes exact bytes, for what [`Client`] would never send.
pub struct RawClient {
    pub reader: BufReader<UnixStream>,
}

impl RawClient {
    pub fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("connect");
        stream.set_read_timeout(Some(HANG)).expect("timeout");
        stream.set_write_timeout(Some(HANG)).expect("timeout");
        Self {
            reader: BufReader::new(stream),
        }
    }

    pub fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.reader.get_mut().write_all(bytes)
    }

    pub fn send(&mut self, line: &str) {
        self.write(format!("{line}\n").as_bytes()).expect("write");
    }

    pub fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).expect("read");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    pub fn ask(&mut self, line: &str) -> Value {
        self.send(line);
        self.receive()
    }

    pub fn assert_disconnected(&mut self) {
        let mut rest = Vec::new();
        match self.reader.read_to_end(&mut rest) {
            Ok(_) => assert_eq!(rest, b"", "unexpected bytes before the end"),
            // Linux reports a peer that closed with unread input this way.
            Err(e) => assert_eq!(e.kind(), ErrorKind::ConnectionReset),
        }
    }
}

pub fn git_repo(path: &Path) {
    let mut git = Command::new("git");
    prepare_git_command(&mut git, "git");
    let status = git.args(["init", "-q"]).arg(path).status().expect("git");
    assert!(status.success());
}
