//! `workpot serve` as a real process: signals, crashes, a second instance and exit codes.

mod common;

use common::{HANG, Home, Service, output, wait_for};
use rustix::fs::{Mode, OFlags};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use workpot_service::protocol::error_code;
use workpot_service::{Client, ClientError};

/// Make the config a pipe, so that a service hangs in its start until somebody has written to it.
fn hold_back_config(home: &Home) {
    let config = home.config_file();
    fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    let status = Command::new("mkfifo").arg(config).status().expect("mkfifo");
    assert!(status.success());
}

/// The other end of that pipe, once a service reads it. Dropping it lets the service see an empty
/// config and go on.
fn wait_for_reader_of_config(home: &Home) -> OwnedFd {
    let mut writer = None;
    wait_for("the service to read its config", || {
        // Refused for as long as nobody reads.
        let flags = OFlags::WRONLY | OFlags::NONBLOCK | OFlags::CLOEXEC;
        writer = rustix::fs::open(home.config_file(), flags, Mode::empty()).ok();
        writer.is_some()
    });
    writer.expect("writer")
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
        hold_back_config(&home);
        let mut service = home.spawn(&["serve"]);
        // It takes the lock and handles signals before it reads the config.
        let config = wait_for_reader_of_config(&home);
        assert!(home.lock_is_held());
        let stop = if by_signal {
            service.signal("TERM");
            None
        } else {
            Some(spawn_stop_that_waits(&home))
        };
        // Time for a wrong exit to show. A slow machine cannot make this fail.
        std::thread::sleep(Duration::from_millis(300));
        assert!(service.is_running(), "ended while it was starting");

        drop(config);

        assert!(service.wait().success(), "by signal: {by_signal}");
        assert!(stop.is_none_or(|mut stop| stop.wait().success()));
        assert!(!home.socket().exists());
    }
}

/// `serve --stop` that has found out that the service does not listen yet.
fn spawn_stop_that_waits(home: &Home) -> Service {
    let child = home
        .command(&["serve", "--stop"])
        .env("RUST_LOG", "workpot_service=debug")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start workpot");
    let mut stop = Service { child };
    let stderr = BufReader::new(stop.child.stderr.take().expect("stderr"));
    let waits = stderr
        .lines()
        .map(|line| line.expect("stderr"))
        .any(|line| line.contains("waiting for a service that is starting"));
    assert!(waits, "ended without waiting");
    stop
}

/// Without the variables that a git hook sets: with them, git would set up the repo that is
/// committed to once more, and not this one.
fn init_repo(path: &Path) {
    let mut git = Command::new("git");
    workpot_core::infra::git::scrub_git_env(&mut git);
    let status = git.args(["init", "-q"]).arg(path).status();
    assert!(status.expect("git").success());
}

#[test]
fn names_in_requests_do_not_depend_on_where_the_service_was_started() {
    let home = Home::new();
    let repo = home.path().join("sample");
    init_repo(&repo);
    let child = home
        .command(&["serve"])
        .current_dir(home.path())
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
    let too_long = home.path().join("s".repeat(120));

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

/// What launchd gives to a service. The watcher takes only 21 folders then.
#[cfg(target_os = "macos")]
#[test]
fn low_limit_of_open_files_does_not_limit_what_is_watched() {
    const REPOS: usize = 14;
    let home = Home::new();
    let config = home.config_file();
    std::fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    std::fs::write(config, format!("max_pinned = {REPOS}\n")).expect("config");
    let command = home.command(&["serve"]);
    let mut limited = Command::new("sh");
    limited.args(["-c", "ulimit -S -n 256 && exec \"$0\" serve"]);
    limited.arg(command.get_program());
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => limited.env(name, value),
            None => limited.env_remove(name),
        };
    }
    limited.stdout(Stdio::null()).stderr(Stdio::null());
    let service = Service {
        child: limited.spawn().expect("start workpot"),
    };
    home.wait_for_service(service.pid());
    let mut client = Client::connect(&home.socket()).expect("connect");
    for number in 0..REPOS {
        let repo = home.path().join(format!("repo{number}"));
        init_repo(&repo);
        let path = client.add_repo(&repo).expect("add").path;
        client
            .set_pinned(path.to_str().expect("utf8"), true)
            .expect("pin");
    }
    // Every project gets a first look, right after the attempt to watch it.
    let mut all_looked_at = || {
        let repos = client.list_repos().expect("list");
        repos.iter().all(|repo| repo.git_refreshed_at.is_some())
    };
    wait_for("a look at each project", &mut all_looked_at);

    let status = client.status(common::HANG).expect("status");

    assert_eq!(status.problems, []);
}
