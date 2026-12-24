//! `workpot serve` as a real process: signals, crashes, a second instance and exit codes.

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use workpot_service::protocol::Hello;
use workpot_service::{Client, ClientError};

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

    fn output(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("run workpot")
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
fn socket_path_that_is_too_long_is_explained() {
    let home = Home::new();
    let too_long = home.directory.path().join("s".repeat(120));

    for args in [&["serve"][..], &["serve", "--stop"]] {
        let output = home
            .command(args)
            .env("WORKPOT_SOCKET", &too_long)
            .output()
            .expect("run workpot");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("socket path is too long"), "{stderr}");
        assert!(stderr.contains("WORKPOT_SOCKET"), "{stderr}");
    }
}

#[test]
fn broken_config_fails_the_start_without_leaving_a_socket() {
    let home = Home::new();
    let config = home.directory.path().join(".config/workpot/config.toml");
    fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    fs::write(&config, "watch_roots = [").expect("config");

    let output = home.output(&["serve"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("config error"));
    assert!(!home.socket().exists());
}
