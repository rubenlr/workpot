#![allow(clippy::disallowed_methods)]

//! The service in this process: protocol, limits, socket and lock. Signals and exit codes of
//! the real binary are covered by `crates/workpot-cli/tests/serve_test.rs`.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use workpot_core::AppState;
use workpot_core::infra::git::prepare_git_command;
use workpot_service::protocol::{MAX_REQUEST_BYTES, PROTOCOL_VERSION, error_code};
use workpot_service::{Client, ClientError, Limits, Server, ServiceError, ServiceLock, Shutdown};

/// Far more than anything here takes; reached only when something hangs.
const HANG: Duration = Duration::from_secs(20);

/// A catalog of its own under `/tmp`, because macOS temp paths are too long for a socket.
struct Workspace {
    directory: TempDir,
}

impl Workspace {
    fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        // An empty config, so that opening the state does not look at the real home directory.
        fs::write(directory.path().join("config.toml"), "").expect("config");
        Self { directory }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn socket(&self) -> PathBuf {
        self.path("workpot.sock")
    }

    fn try_lock(&self) -> Option<ServiceLock> {
        ServiceLock::try_acquire(&self.path("workpot.lock")).expect("lock")
    }

    fn open_state(&self) -> AppState {
        AppState::open_with_paths(self.path("config.toml"), self.path("workpot.db")).expect("state")
    }

    fn bind(&self, shutdown: &Arc<Shutdown>) -> Result<Server, ServiceError> {
        let lock = self.try_lock().expect("lock is free");
        Server::bind(
            &self.socket(),
            self.open_state(),
            lock,
            Arc::clone(shutdown),
        )
    }

    fn start(&self) -> Service {
        self.start_with(Limits::default())
    }

    fn start_with(&self, limits: Limits) -> Service {
        let shutdown = Arc::new(Shutdown::new().expect("shutdown"));
        let server = self.bind(&shutdown).expect("bind").with_limits(limits);
        Service {
            socket: self.socket(),
            shutdown,
            thread: Some(thread::spawn(move || server.run())),
        }
    }
}

/// A running service. Stops when dropped, so that a failing test leaves nothing behind.
struct Service {
    socket: PathBuf,
    shutdown: Arc<Shutdown>,
    thread: Option<JoinHandle<Result<(), ServiceError>>>,
}

impl Service {
    fn client(&self) -> Client {
        Client::connect(&self.socket).expect("connect")
    }

    fn raw(&self) -> RawClient {
        RawClient::connect(&self.socket)
    }

    fn stop(mut self) {
        self.shutdown.trigger();
        self.join();
    }

    fn join(&mut self) {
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
struct RawClient {
    reader: BufReader<UnixStream>,
}

impl RawClient {
    fn connect(socket: &Path) -> Self {
        let stream = UnixStream::connect(socket).expect("connect");
        stream.set_read_timeout(Some(HANG)).expect("timeout");
        stream.set_write_timeout(Some(HANG)).expect("timeout");
        Self {
            reader: BufReader::new(stream),
        }
    }

    fn write(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.reader.get_mut().write_all(bytes)
    }

    fn send(&mut self, line: &str) {
        self.write(format!("{line}\n").as_bytes()).expect("write");
    }

    fn receive(&mut self) -> Value {
        let mut line = String::new();
        self.reader.read_line(&mut line).expect("read");
        serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line:?}"))
    }

    fn ask(&mut self, line: &str) -> Value {
        self.send(line);
        self.receive()
    }

    fn assert_disconnected(&mut self) {
        let mut rest = Vec::new();
        match self.reader.read_to_end(&mut rest) {
            Ok(_) => assert_eq!(rest, b"", "unexpected bytes before the end"),
            // Linux reports a peer that closed with unread input this way.
            Err(e) => assert_eq!(e.kind(), ErrorKind::ConnectionReset),
        }
    }
}

fn hello(id: u64) -> String {
    json!({"protocol": PROTOCOL_VERSION, "id": id, "method": "service.hello"}).to_string()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

fn git_repo(path: &Path) {
    let mut git = Command::new("git");
    prepare_git_command(&mut git, "git");
    let status = git.args(["init", "-q"]).arg(path).status().expect("git");
    assert!(status.success());
}

#[test]
fn hello_describes_the_service() {
    let workspace = Workspace::new();
    let service = workspace.start();

    let hello = service.client().hello().expect("hello");

    assert_eq!(hello.service_version, workpot_service::version());
    assert_eq!(hello.protocol, PROTOCOL_VERSION);
    assert_eq!(hello.pid, std::process::id());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let age = now.abs_diff(u64::try_from(hello.started_at).expect("positive"));
    assert!(age <= HANG.as_secs(), "started {age} s from now");
}

#[test]
fn repos_list_returns_the_catalog() {
    let workspace = Workspace::new();
    let repo = workspace.path("sample");
    git_repo(&repo);
    let expected = {
        let state = workspace.open_state();
        state.register_manual(&repo).expect("register");
        state.add_tag_to_only_repo("work");
        state.list_repos().expect("list")
    };
    let service = workspace.start();

    let repos = service.client().list_repos().expect("repos");

    assert_eq!(repos.len(), 1);
    assert_eq!(repos[0].name, "sample");
    assert_eq!(repos[0].tags, ["work"]);
    assert_eq!(repos, expected);
}

#[test]
fn repos_have_stable_snake_case_keys() {
    let workspace = Workspace::new();
    let repo = workspace.path("sample");
    git_repo(&repo);
    let state = workspace.open_state();
    state.register_manual(&repo).expect("register");
    drop(state);
    let service = workspace.start();

    let response = service
        .raw()
        .ask(r#"{"protocol":1,"id":1,"method":"repos.list"}"#);

    let record = &response["result"]["repos"][0];
    assert_eq!(record["name"], "sample");
    assert_eq!(record["pinned"], false);
    assert_eq!(record["alias"], Value::Null, "unknown values are null");
    for key in ["path", "is_dirty", "git_common_dir", "last_opened_at"] {
        assert!(record.get(key).is_some(), "missing {key}: {record}");
    }
}

#[test]
fn failing_method_reports_an_internal_error_and_keeps_the_connection() {
    let workspace = Workspace::new();
    let service = workspace.start();
    // Only now: opening a broken catalog would repair it.
    workspace
        .open_state()
        .db()
        .with_write(|conn| Ok(conn.execute_batch("ALTER TABLE locations RENAME TO gone")?))
        .expect("break the catalog");
    let mut client = service.raw();

    let response = client.ask(r#"{"protocol":1,"id":1,"method":"repos.list"}"#);

    assert_eq!(response["error"]["code"], error_code::INTERNAL);
    assert_eq!(client.ask(&hello(2))["id"], 2);
}

trait SeedCatalog {
    fn add_tag_to_only_repo(&self, tag: &str);
}

impl SeedCatalog for AppState {
    fn add_tag_to_only_repo(&self, tag: &str) {
        let repos = self.list_repos().expect("list");
        let path = repos[0].path.to_str().expect("utf8 path");
        self.add_tag(path, tag).expect("tag");
    }
}

#[test]
fn responses_follow_the_wire_format() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.raw();

    assert_eq!(
        client.ask(r#"{"protocol":1,"id":5,"method":"repos.list","params":{}}"#),
        json!({"id": 5, "result": {"repos": []}})
    );

    client
        .write(format!("{}\n{}\n", hello(6), hello(7)).as_bytes())
        .expect("write");
    assert_eq!(client.receive()["id"], 6);
    assert_eq!(client.receive()["id"], 7);
}

#[test]
fn another_protocol_is_refused_with_the_service_version() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.raw();

    let response = client.ask(r#"{"protocol":2,"id":3,"method":"service.hello"}"#);

    assert_eq!(response["id"], 3);
    let error = &response["error"];
    assert_eq!(error["code"], error_code::UNSUPPORTED_PROTOCOL);
    assert_eq!(error["service_version"], workpot_service::version());
    assert_eq!(error["protocol"], PROTOCOL_VERSION);
    let message = error["message"].as_str().expect("message");
    assert!(message.contains(workpot_service::version()), "{message}");
    assert!(message.contains("restart"), "{message}");

    assert_eq!(client.ask(&hello(4))["id"], 4, "still connected");
}

#[test]
fn unknown_method_is_an_error_and_keeps_the_connection() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.raw();

    let response = client.ask(r#"{"protocol":1,"id":1,"method":"repos.explode","params":{}}"#);

    assert_eq!(response["error"]["code"], error_code::UNKNOWN_METHOD);
    assert_eq!(client.ask(&hello(2))["id"], 2);
}

#[test]
fn malformed_line_closes_only_its_own_connection() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut bystander = service.raw();
    assert_eq!(bystander.ask(&hello(1))["id"], 1);
    let mut broken = service.raw();

    let response = broken.ask("this is not json");

    assert_eq!(response["id"], Value::Null);
    assert_eq!(response["error"]["code"], error_code::MALFORMED_REQUEST);
    broken.assert_disconnected();
    assert_eq!(bystander.ask(&hello(2))["id"], 2);
}

#[test]
fn half_a_line_before_the_end_of_input_is_malformed() {
    let workspace = Workspace::new();
    let service = workspace.start();
    let mut client = service.raw();

    client.write(br#"{"protocol":1,"id":1"#).expect("write");
    let stream = client.reader.get_ref();
    stream
        .shutdown(std::net::Shutdown::Write)
        .expect("end of input");

    let response = client.receive();
    assert_eq!(response["error"]["code"], error_code::MALFORMED_REQUEST);
    client.assert_disconnected();
}

#[test]
fn request_line_is_limited_to_one_mebibyte() {
    let workspace = Workspace::new();
    let service = workspace.start();

    let start = r#"{"protocol":1,"id":1,"method":"service.hello","params":{"pad":""#;
    let end = r#""}}"#;
    let pad = "x".repeat(MAX_REQUEST_BYTES - start.len() - end.len());
    let longest = format!("{start}{pad}{end}");
    assert_eq!(longest.len(), 1024 * 1024);
    assert_eq!(service.raw().ask(&longest)["id"], 1);

    // No newline: the service must give up while reading and not collect the rest.
    let mut endless = service.raw();
    let chunk = vec![b'x'; 64 * 1024];
    let refused = (0..256).any(|_| endless.write(&chunk).is_err());
    assert!(refused, "the service read 16 MiB of one line");
    let response = endless.receive();
    assert_eq!(response["error"]["code"], error_code::REQUEST_TOO_LARGE);
    endless.assert_disconnected();
}

#[test]
fn silent_and_slow_clients_are_disconnected_and_block_nobody() {
    let workspace = Workspace::new();
    let request_timeout = Duration::from_millis(400);
    let service = workspace.start_with(Limits {
        request_timeout,
        ..Limits::default()
    });
    let started = Instant::now();
    let mut silent = service.raw();
    let mut half = service.raw();
    half.write(br#"{"protocol":1,"#).expect("half a line");

    service.client().hello().expect("others are served");
    assert!(
        started.elapsed() < request_timeout,
        "served without waiting"
    );

    // One byte at a time must not extend the time limit.
    while half.write(b" ").is_ok() {
        assert!(started.elapsed() < HANG, "a slow line never timed out");
        thread::sleep(Duration::from_millis(20));
    }
    silent.assert_disconnected();
    assert!(started.elapsed() >= request_timeout);
}

#[test]
fn request_from_a_client_that_already_left_does_no_harm() {
    let workspace = Workspace::new();
    let service = workspace.start();

    for _ in 0..20 {
        service.raw().send(&hello(1));
    }

    service.client().hello().expect("still serving");
}

#[test]
fn clients_beyond_the_limit_are_turned_away() {
    let workspace = Workspace::new();
    let service = workspace.start_with(Limits {
        max_connections: 1,
        ..Limits::default()
    });
    let mut first = service.raw();
    assert_eq!(first.ask(&hello(1))["id"], 1);

    let Err(ClientError::Service(error)) = service.client().hello() else {
        panic!("the second client must be refused");
    };
    assert_eq!(error.code, error_code::TOO_MANY_CONNECTIONS);

    drop(first);
    let deadline = Instant::now() + HANG;
    while service.client().hello().is_err() {
        assert!(Instant::now() < deadline, "the place never became free");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn only_the_user_can_reach_the_service() {
    let workspace = Workspace::new();
    // As an older version created it.
    fs::set_permissions(
        workspace.directory.path(),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    let _service = workspace.start();

    assert_eq!(mode(&workspace.socket()), 0o600);
    assert_eq!(mode(&workspace.path("workpot.lock")), 0o600);
    assert_eq!(mode(workspace.directory.path()), 0o700);
}

#[test]
fn missing_socket_directory_is_created_private_and_an_existing_one_is_left_alone() {
    let workspace = Workspace::new();
    let shared = workspace.path("shared");
    fs::create_dir(&shared).expect("mkdir");
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).expect("chmod");

    for (directory, expected) in [(workspace.path("new"), 0o700), (shared, 0o755)] {
        let shutdown = Arc::new(Shutdown::new().expect("shutdown"));
        let lock = workspace.try_lock().expect("lock");
        let server = Server::bind(
            &directory.join("s.sock"),
            workspace.open_state(),
            lock,
            shutdown,
        )
        .expect("bind");
        assert_eq!(mode(&directory), expected);
        drop(server);
    }
}

#[test]
fn stale_socket_after_a_crash_is_replaced() {
    let workspace = Workspace::new();
    drop(UnixListener::bind(workspace.socket()).expect("crashed service"));
    assert!(matches!(
        Client::connect(&workspace.socket()),
        Err(ClientError::NotRunning(_))
    ));

    let service = workspace.start();

    service.client().hello().expect("hello");
    assert_eq!(mode(&workspace.socket()), 0o600);
}

#[test]
fn socket_of_a_live_process_and_ordinary_files_are_not_replaced() {
    let workspace = Workspace::new();
    let shutdown = Arc::new(Shutdown::new().expect("shutdown"));

    let live = UnixListener::bind(workspace.socket()).expect("other service");
    assert!(matches!(
        workspace.bind(&shutdown),
        Err(ServiceError::SocketInUse(_))
    ));
    UnixStream::connect(workspace.socket()).expect("other service still reachable");
    drop(live);
    fs::remove_file(workspace.socket()).expect("cleanup");

    fs::write(workspace.socket(), "precious").expect("file");
    assert!(matches!(
        workspace.bind(&shutdown),
        Err(ServiceError::NotASocket(_))
    ));
    assert_eq!(
        fs::read_to_string(workspace.socket()).expect("kept"),
        "precious"
    );
}

#[test]
fn second_instance_cannot_lock_and_a_waiting_one_takes_over() {
    let workspace = Workspace::new();
    let service = workspace.start();
    assert!(workspace.try_lock().is_none());

    let lock_path = workspace.path("workpot.lock");
    let waiting = thread::spawn(move || ServiceLock::acquire(&lock_path).expect("lock"));
    thread::sleep(Duration::from_millis(100));
    assert!(!waiting.is_finished(), "took a lock that is held");

    service.stop();
    let _lock = waiting.join().expect("waiting instance");
    assert!(workspace.try_lock().is_none());
}

#[test]
fn shutdown_request_returns_when_everything_is_released() {
    let workspace = Workspace::new();
    let mut service = workspace.start();
    let mut idle = service.raw();
    assert_eq!(idle.ask(&hello(1))["id"], 1);
    let started = Instant::now();

    service.client().shut_down().expect("shutdown");

    assert!(!workspace.socket().exists());
    assert!(workspace.try_lock().is_some(), "lock is free");
    assert!(
        started.elapsed() < Limits::default().shutdown_grace,
        "an idle client held up the shutdown"
    );
    idle.assert_disconnected();
    service.join();
}

/// Ends when both directions are full: the service is then stuck writing a response.
fn send_without_reading(client: &mut RawClient) {
    assert_eq!(client.ask(&hello(0))["id"], 0, "accepted");
    let stream = client.reader.get_mut();
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .expect("timeout");
    let requests = format!("{}\n", hello(1)).repeat(1000);
    while stream.write_all(requests.as_bytes()).is_ok() {}
}

#[test]
fn client_that_never_reads_is_disconnected() {
    let workspace = Workspace::new();
    let service = workspace.start_with(Limits {
        write_stall_timeout: Duration::from_millis(400),
        max_connections: 1,
        ..Limits::default()
    });
    let mut deaf = service.raw();
    send_without_reading(&mut deaf);

    // Its place becomes free although it is still connected on its side.
    let deadline = Instant::now() + HANG;
    while service.client().hello().is_err() {
        assert!(Instant::now() < deadline, "the client was never dropped");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn shutdown_does_not_wait_for_a_client_that_never_reads() {
    let workspace = Workspace::new();
    let service = workspace.start_with(Limits {
        shutdown_grace: Duration::from_millis(200),
        ..Limits::default()
    });
    let mut deaf = service.raw();
    send_without_reading(&mut deaf);

    let started = Instant::now();
    service.stop();
    assert!(started.elapsed() < Limits::default().write_stall_timeout);
    assert!(workspace.try_lock().is_some());
}

#[test]
fn shutdown_during_startup_is_not_lost() {
    let workspace = Workspace::new();
    let shutdown = Arc::new(Shutdown::new().expect("shutdown"));
    shutdown.trigger();

    let server = workspace.bind(&shutdown).expect("bind");
    assert!(workspace.socket().exists());
    server.run().expect("stops at once");

    assert!(!workspace.socket().exists());
}

#[test]
fn socket_that_someone_else_put_there_is_not_removed() {
    let workspace = Workspace::new();
    let service = workspace.start();
    // Keeps the inode in use, so that the new socket cannot get the same number.
    fs::rename(workspace.socket(), workspace.path("old.sock")).expect("rename");
    let _other = UnixListener::bind(workspace.socket()).expect("other service");

    service.stop();

    UnixStream::connect(workspace.socket()).expect("other service still reachable");
}

#[test]
fn client_stops_a_service_of_another_version() {
    let workspace = Workspace::new();
    let listener = UnixListener::bind(workspace.socket()).expect("newer service");
    let service = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let mut client = RawClient {
            reader: BufReader::new(stream),
        };
        let first = client.receive();
        client.send(
            &json!({"id": first["id"], "error": {
                "code": "unsupported_protocol", "message": "restart", "protocol": 9,
            }})
            .to_string(),
        );
        let second = client.receive();
        client.send(&json!({"id": second["id"], "result": {}}).to_string());
        (first, second)
    });

    Client::connect(&workspace.socket())
        .expect("connect")
        .shut_down()
        .expect("shutdown");

    let (first, second) = service.join().expect("newer service");
    assert_eq!(first["protocol"], PROTOCOL_VERSION);
    assert_eq!(second["protocol"], 9);
    assert_eq!(second["method"], "service.shutdown");
}

#[test]
fn client_reports_a_missing_service_and_a_path_that_is_too_long() {
    let workspace = Workspace::new();
    assert!(matches!(
        Client::connect(&workspace.socket()),
        Err(ClientError::NotRunning(_))
    ));

    let too_long = workspace.path(&"s".repeat(120));
    let error = Client::connect(&too_long)
        .expect_err("too long")
        .to_string();
    assert!(error.contains("too long"), "{error}");
}
