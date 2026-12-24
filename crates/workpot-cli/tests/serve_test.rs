//! `workpot serve` as a real process: signals, crashes, a second instance and exit codes.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use workpot_service::protocol::{Hello, error_code};
use workpot_service::{Client, ClientError, ServiceLock};

/// Far more than anything here takes; reached only when something hangs.
const HANG: Duration = Duration::from_secs(30);

/// A home directory and a socket of their own. Under `/tmp`, because macOS temp paths are too
/// long for a socket.
struct Home {
    directory: TempDir,
}

impl Home {
    fn new() -> Self {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        Self { directory }
    }

    fn socket(&self) -> PathBuf {
        self.directory.path().join("w.sock")
    }

    fn command(&self, args: &[&str]) -> Command {
        let home = self.directory.path();
        let mut command = Command::new(env!("CARGO_BIN_EXE_workpot"));
        command
            .args(args)
            .env("HOME", home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("WORKPOT_SOCKET", self.socket())
            .env_remove("RUST_LOG")
            .stdin(Stdio::null());
        command
    }

    fn data_dir(&self) -> PathBuf {
        let home = self.directory.path();
        if cfg!(target_os = "macos") {
            home.join("Library/Application Support/workpot")
        } else {
            home.join(".local/share/workpot")
        }
    }

    fn lock_is_held(&self) -> bool {
        ServiceLock::is_held(&self.data_dir().join("workpot.lock")).expect("lock")
    }

    fn config_file(&self) -> PathBuf {
        self.directory.path().join(".config/workpot/config.toml")
    }

    /// Make the config a pipe, so that a service hangs in its start until
    /// [`Self::provide_config`].
    fn hold_back_config(&self) {
        let config = self.config_file();
        fs::remove_file(&config).ok();
        fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
        let status = Command::new("mkfifo").arg(config).status().expect("mkfifo");
        assert!(status.success());
    }

    /// Let the reader see an empty file. Does not hang when nobody reads any more.
    fn provide_config(&self) {
        let both_ends = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.config_file());
        drop(both_ends.expect("open the pipe"));
    }

    fn output(&self, args: &[&str]) -> Output {
        output(self.command(args))
    }

    fn spawn(&self, args: &[&str]) -> Service {
        let child = self
            .command(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start workpot");
        Service { child }
    }

    fn start(&self) -> Service {
        let mut service = self.spawn(&["serve"]);
        let hello = self.wait_for_service(service.pid());
        assert_eq!(hello.pid, service.pid());
        assert!(service.is_running());
        service
    }

    fn hello(&self) -> Result<Hello, ClientError> {
        Client::connect(&self.socket())?.hello()
    }

    fn wait_for_service(&self, pid: u32) -> Hello {
        let mut last = None;
        wait_for("the service to answer", || {
            last = self.hello().ok().filter(|hello| hello.pid == pid);
            last.is_some()
        });
        last.expect("hello")
    }
}

/// Killed when dropped, so that a failing test leaves no process behind.
struct Service {
    child: Child,
}

impl Service {
    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn is_running(&mut self) -> bool {
        self.child.try_wait().expect("status").is_none()
    }

    fn signal(&self, name: &str) {
        let status = Command::new("kill")
            .args(["-s", name, &self.pid().to_string()])
            .status()
            .expect("kill");
        assert!(status.success());
    }

    fn wait(&mut self) -> ExitStatus {
        let mut status = None;
        wait_for("the service to end", || {
            status = self.child.try_wait().expect("status");
            status.is_some()
        });
        status.expect("status")
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Both fail only when the process has ended already.
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

/// Like [`Command::output`], but a command that hangs is killed and fails the test. For
/// commands that print less than a pipe holds.
fn output(mut command: Command) -> Output {
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start workpot");
    let mut service = Service { child };
    let status = service.wait();
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    let child = &mut service.child;
    let pipes = (child.stdout.take(), child.stderr.take());
    pipes
        .0
        .expect("stdout")
        .read_to_end(&mut stdout)
        .expect("stdout");
    pipes
        .1
        .expect("stderr")
        .read_to_end(&mut stderr)
        .expect("stderr");
    Output {
        status,
        stdout,
        stderr,
    }
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn termination_signals_end_the_service_cleanly() {
    for signal in ["TERM", "INT"] {
        let home = Home::new();
        let mut service = home.start();

        service.signal(signal);

        assert!(service.wait().success(), "{signal}");
        assert!(!home.socket().exists(), "{signal} left the socket behind");
    }
}

#[test]
fn service_starts_again_after_a_crash() {
    let home = Home::new();
    let mut crashed = home.start();
    crashed.signal("KILL");
    assert!(crashed.wait().signal().is_some());
    assert!(home.socket().exists(), "a killed service cannot clean up");

    home.start();
}

#[test]
fn autostart_leaves_a_running_service_alone() {
    let home = Home::new();
    let first = home.start();

    let second = home.output(&["serve", "--autostart"]);

    assert!(second.status.success());
    assert_eq!(home.hello().expect("hello").pid, first.pid());
}

#[test]
fn autostart_serves_when_nothing_runs() {
    let home = Home::new();
    let service = home.spawn(&["serve", "--autostart"]);
    home.wait_for_service(service.pid());
}

#[test]
fn simultaneous_starts_after_a_crash_leave_one_service() {
    let home = Home::new();
    let mut crashed = home.start();
    crashed.signal("KILL");
    crashed.wait();

    let mut running: Vec<Service> = (0..6)
        .map(|_| home.spawn(&["serve", "--autostart"]))
        .collect();
    wait_for("all but one to give way", || {
        running.retain_mut(Service::is_running);
        running.len() <= 1
    });

    let survivor = running.first().expect("one service keeps running");
    home.wait_for_service(survivor.pid());
}

#[test]
fn second_service_waits_and_takes_over() {
    let home = Home::new();
    let mut first = home.start();
    let mut second = home.spawn(&["serve"]);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        second.is_running(),
        "a supervisor would restart it in a loop"
    );
    assert_eq!(home.hello().expect("hello").pid, first.pid());

    first.signal("TERM");

    assert!(first.wait().success());
    home.wait_for_service(second.pid());
}

#[test]
fn waiting_service_can_be_ended() {
    let home = Home::new();
    let first = home.start();
    let mut second = home.spawn(&["serve"]);
    std::thread::sleep(Duration::from_millis(300));

    second.signal("TERM");

    second.wait();
    assert_eq!(home.hello().expect("hello").pid, first.pid());
}

#[test]
fn stop_ends_the_service_and_is_idempotent() {
    let home = Home::new();
    let mut service = home.start();

    let stopped = home.output(&["serve", "--stop"]);

    assert!(stopped.status.success());
    assert_eq!(
        String::from_utf8_lossy(&stopped.stdout),
        "service stopped\n"
    );
    assert!(!home.socket().exists());
    assert!(service.wait().success());

    let again = home.output(&["serve", "--stop"]);
    assert!(again.status.success());
    assert_eq!(
        String::from_utf8_lossy(&again.stdout),
        "service is not running\n"
    );
}

#[test]
fn simultaneous_stops_all_succeed() {
    for _ in 0..5 {
        let home = Home::new();
        let _service = home.start();
        let mut stops: Vec<Service> = (0..6).map(|_| home.spawn(&["serve", "--stop"])).collect();
        for stop in &mut stops {
            assert!(stop.wait().success());
        }
        assert!(!home.lock_is_held());
    }
}

/// Keeps a service busy with stopping: it waits for a client that does not read its answers.
fn hold_up_shutdown(home: &Home) -> UnixStream {
    let mut deaf = UnixStream::connect(home.socket()).expect("connect");
    deaf.set_read_timeout(Some(HANG)).expect("timeout");
    deaf.set_write_timeout(Some(Duration::from_secs(1)))
        .expect("timeout");
    let hello = "{\"protocol\":1,\"id\":1,\"method\":\"service.hello\"}\n";
    // An answer proves that the service has accepted this client.
    deaf.write_all(hello.as_bytes()).expect("write");
    assert_eq!(deaf.read(&mut [0]).expect("answer"), 1);
    let requests = hello.repeat(1000);
    while deaf.write_all(requests.as_bytes()).is_ok() {}
    deaf
}

#[test]
fn stop_waits_for_a_service_that_is_already_stopping() {
    let home = Home::new();
    let mut service = home.start();
    let _deaf = hold_up_shutdown(&home);
    service.signal("TERM");
    wait_for("the socket to go", || !home.socket().exists());
    assert!(home.lock_is_held(), "the service must still be stopping");

    let stopped = home.output(&["serve", "--stop"]);

    assert!(stopped.status.success());
    assert_eq!(
        String::from_utf8_lossy(&stopped.stdout),
        "service stopped\n"
    );
    assert!(!home.lock_is_held());
    assert!(service.wait().success());
}

#[test]
fn autostart_replaces_a_service_that_is_stopping() {
    let home = Home::new();
    let first = home.start();
    let _deaf = hold_up_shutdown(&home);
    first.signal("TERM");
    wait_for("the socket to go", || !home.socket().exists());
    assert!(home.lock_is_held(), "the service must still be stopping");

    let second = home.spawn(&["serve", "--autostart"]);

    home.wait_for_service(second.pid());
}

#[test]
fn signal_and_stop_reach_a_service_that_is_still_starting() {
    for by_signal in [true, false] {
        let home = Home::new();
        home.hold_back_config();
        let mut service = home.spawn(&["serve"]);
        wait_for("the service to take the lock", || home.lock_is_held());
        // The signal handlers follow the lock at once, then reading the config hangs.
        std::thread::sleep(Duration::from_millis(300));
        let stop = if by_signal {
            service.signal("TERM");
            None
        } else {
            Some(home.spawn(&["serve", "--stop"]))
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(service.is_running(), "ended while it was starting");

        home.provide_config();

        assert!(service.wait().success(), "by signal: {by_signal}");
        assert!(stop.is_none_or(|mut stop| stop.wait().success()));
        assert!(!home.socket().exists());
    }
}

#[test]
fn names_in_requests_do_not_depend_on_where_the_service_was_started() {
    let home = Home::new();
    let repo = home.directory.path().join("sample");
    let init = Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&repo)
        .status();
    assert!(init.expect("git").success());
    let child = home
        .command(&["serve"])
        .current_dir(home.directory.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("start workpot");
    let service = Service { child };
    home.wait_for_service(service.pid());
    let mut client = Client::connect(&home.socket()).expect("connect");
    let added = client.add_repo(&repo).expect("add");

    let relative = client.resolve_repo("./sample");
    assert!(
        matches!(&relative, Err(ClientError::Service(e)) if e.code == error_code::NOT_FOUND),
        "{relative:?}"
    );
    let by_name = client.resolve_repo("sample").expect("by name");
    assert_eq!(by_name, added.path.display().to_string());
}

#[test]
fn socket_path_that_is_too_long_is_explained() {
    let home = Home::new();
    let too_long = home.directory.path().join("s".repeat(120));

    for args in [&["serve"][..], &["serve", "--stop"]] {
        let mut command = home.command(args);
        command.env("WORKPOT_SOCKET", &too_long);
        let output = output(command);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("socket path is too long"), "{stderr}");
        assert!(stderr.contains("WORKPOT_SOCKET"), "{stderr}");
    }
}

#[test]
fn broken_config_fails_the_start_without_leaving_a_socket() {
    let home = Home::new();
    let config = home.config_file();
    fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    fs::write(&config, "watch_roots = [").expect("config");

    let output = home.output(&["serve"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("config error"));
    assert!(!home.socket().exists());
}
