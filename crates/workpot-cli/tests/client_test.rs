//! Commands as clients of the service: they start it, share it and explain what is wrong with it.

mod common;

use common::{Home, kill, output, wait_for};
use rustix::fs::{Mode, OFlags};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn succeed(home: &Home, args: &[&str]) -> String {
    succeed_in(home, home.path(), args)
}

fn succeed_in(home: &Home, directory: &Path, args: &[&str]) -> String {
    let mut command = home.command(args);
    command.current_dir(directory);
    let output = output(command);
    assert!(output.status.success(), "{args:?}: {output:?}");
    stdout(&output)
}

fn fail_in(home: &Home, directory: &Path, args: &[&str]) -> String {
    let mut command = home.command(args);
    command.current_dir(directory);
    let output = output(command);
    assert_eq!(output.status.code(), Some(1), "{args:?}: {output:?}");
    stderr(&output)
}

fn serving_pid(home: &Home) -> u32 {
    home.hello().expect("a service").pid
}

fn git_init(path: &Path) {
    let mut command = Command::new("git");
    workpot_core::infra::git::scrub_git_env(&mut command);
    let status = command.args(["init", "-q"]).arg(path).status();
    assert!(status.expect("git").success());
}

fn write_script(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, script).expect("script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

#[test]
fn first_command_starts_a_service_and_the_next_one_uses_it() {
    let home = Home::new();

    succeed(&home, &["list"]);
    let pid = serving_pid(&home);
    succeed(&home, &["paths"]);

    assert_eq!(serving_pid(&home), pid);
    let log = fs::metadata(home.data_dir().join("service.log")).expect("service.log");
    assert_eq!(log.permissions().mode() & 0o777, 0o600);
    assert!(home.service_log().contains("listens on"));
}

#[test]
fn service_is_detached_from_the_command_that_started_it() {
    let home = Home::new();
    let pipe = home.path().join("pipe");
    let made = Command::new("mkfifo").arg(&pipe).status().expect("mkfifo");
    assert!(made.success());
    let reader = rustix::fs::open(
        &pipe,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .expect("open");
    let workpot = home.command(&["list"]);

    // A script that holds a file open for its commands, as `flock 9` does.
    let mut script = Command::new("sh");
    script
        .args(["-c", r#""$0" list 9>"$1""#])
        .arg(workpot.get_program())
        .arg(&pipe)
        .env("GIT_DIR", "/nonexistent")
        .stdin(Stdio::null());
    for (name, value) in workpot.get_envs() {
        match value {
            Some(value) => script.env(name, value),
            None => script.env_remove(name),
        };
    }
    // Reads the output to its end, which never comes if the service holds on to it.
    assert!(output(script).status.success());

    let left = fs::File::from(reader).read(&mut [0]);
    assert_eq!(left.expect("nobody writes any more"), 0);
    let pid = serving_pid(&home);
    let group = Command::new("ps")
        .args(["-o", "pgid=", "-p", &pid.to_string()])
        .output()
        .expect("ps");
    assert_eq!(stdout(&group).trim(), pid.to_string());
    // Would be about the repo of the hook that ran the command.
    let repo = home.path().join("sample");
    git_init(&repo);
    succeed(&home, &["repo", "add", "sample"]);
    succeed(&home, &["sync", "local"]);
    assert!(succeed(&home, &["repo", "list"]).contains("clean"));
}

#[test]
fn commands_that_start_together_end_up_with_one_service() {
    for round in 0..3 {
        let home = Home::new();
        let mut commands: Vec<_> = (0..8).map(|_| home.spawn(&["list"])).collect();
        for command in &mut commands {
            assert!(command.wait().success(), "round {round}");
        }

        succeed(&home, &["serve", "--stop"]);

        // One that was not needed would have taken over by now, or be about to.
        std::thread::sleep(Duration::from_millis(100));
        assert!(!home.lock_is_held(), "round {round}");
    }
}

#[test]
fn next_command_recovers_from_a_service_that_was_killed() {
    let home = Home::new();
    succeed(&home, &["list"]);
    let killed = serving_pid(&home);
    assert!(kill("KILL", killed));
    wait_for("the service to end", || !home.lock_is_held());
    assert!(home.socket().exists(), "a killed service cannot clean up");

    succeed(&home, &["list"]);

    assert_ne!(serving_pid(&home), killed);
}

#[test]
fn command_reports_a_service_that_dies_under_it() {
    let home = Home::new();
    let providers = home.path().join("cli");
    let begun = providers.join("begun");
    // Ends with the home directory at the latest.
    let hang = format!(
        "#!/bin/sh\ntouch '{0}'\nwhile [ -e '{0}' ]; do sleep 0.05; done\n",
        begun.display()
    );
    write_script(&providers.join("glab"), &hang);
    let clones = home.path().join("clones").display().to_string();
    let mut add = home.command(&[
        "remotes",
        "add",
        "acme/platform",
        "--provider",
        "gitlab",
        "--host",
        "git.example.com",
        "--clone-root",
        &clones,
    ]);
    add.env("WORKPOT_CLI_DIR", &providers);
    let waiting = std::thread::spawn(move || output(add));
    wait_for("the sync to begin", || begun.exists());

    assert!(kill("KILL", serving_pid(&home)));

    let cut_off = waiting.join().expect("command");
    assert_eq!(cut_off.status.code(), Some(1));
    let message = stderr(&cut_off);
    assert!(message.contains("closed the connection"), "{message}");
    fs::remove_file(&begun).expect("let the provider end");
    assert!(succeed(&home, &["remotes", "list"]).contains("platform"));
}

#[test]
fn command_does_not_wait_forever_for_a_suspended_service() {
    let home = Home::new();
    succeed(&home, &["list"]);
    let pid = serving_pid(&home);
    assert!(kill("STOP", pid));
    let begun = Instant::now();

    let message = fail_in(&home, home.path(), &["list"]);

    assert!(kill("CONT", pid));
    assert!(begun.elapsed() < Duration::from_secs(15));
    assert!(message.contains("did not answer within 5"), "{message}");
}

#[test]
fn failed_start_tells_the_reason_and_the_log() {
    let home = Home::new();
    let config = home.config_file();
    fs::create_dir_all(config.parent().expect("parent")).expect("mkdir");
    fs::write(&config, "watch_roots = [").expect("config");

    let message = fail_in(&home, home.path(), &["list"]);

    assert!(
        message.starts_with("failed to open workpot: config error"),
        "{message}"
    );
    let log = home.data_dir().join("service.log");
    assert!(message.contains(&log.display().to_string()), "{message}");
}

#[test]
fn service_of_another_protocol_is_named_with_the_way_to_restart_it() {
    let home = Home::new();
    let listener = UnixListener::bind(home.socket()).expect("bind");
    let service = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut client, _) = listener.accept().expect("accept");
            let mut request = String::new();
            BufReader::new(&client)
                .read_line(&mut request)
                .expect("request");
            let refused = concat!(
                r#"{"id":1,"error":{"code":"unsupported_protocol","message":"no","#,
                r#""service_version":"9.8.7","protocol":2}}"#,
                "\n"
            );
            client.write_all(refused.as_bytes()).expect("answer");
        }
    });

    for args in [&["list"][..], &["db", "reset"]] {
        let message = fail_in(&home, home.path(), args);
        for part in [
            "workpot service 9.8.7 speaks protocol 2",
            "brew services restart workpot",
            "workpot serve --stop",
        ] {
            assert!(message.contains(part), "{args:?}: {message}");
        }
    }
    service.join().expect("service");
}

#[test]
fn relative_paths_lead_from_the_directory_of_the_command() {
    let home = Home::new();
    let (one, two) = (home.path().join("one"), home.path().join("two"));
    git_init(&one.join("sample"));
    git_init(&two.join("sample"));
    symlink(one.join("sample"), home.path().join("link")).expect("symlink");
    // Starts the service somewhere else.
    succeed_in(&home, &two, &["repo", "add", "sample"]);
    succeed_in(&home, &one.join("sample"), &["repo", "add", "."]);

    succeed_in(&home, &one, &["tag", "add", "./sample", "first"]);
    for (directory, repo) in [
        (&one, "../one/sample"),
        (&two, "../one/sample/"),
        (&two, "../link"),
    ] {
        let tags = succeed_in(&home, directory, &["tag", "list", repo]);
        assert_eq!(tags, "first\n", "{repo}");
    }
    let tags = succeed_in(&home, &two, &["tag", "list", "./sample"]);
    assert_eq!(tags, "(no tags)\n");
    assert!(fail_in(&home, &one, &["tag", "list", "sample"]).contains("ambiguous"));

    let missing = fail_in(&home, &one, &["repo", "add", "../one/missing"]);
    assert_eq!(
        missing,
        "repo add failed: invalid path: path does not exist: ../one/missing\n"
    );
    let removed = succeed_in(&home, &one, &["repo", "remove", "../two/sample"]);
    assert_eq!(removed, "removed: ../two/sample\n");
}

#[test]
fn db_reset_goes_through_a_running_service() {
    let home = Home::new();
    let repo = home.path().join("sample");
    git_init(&repo);
    succeed(&home, &["repo", "add", "sample"]);
    let pid = serving_pid(&home);

    let deleted = succeed(&home, &["db", "reset"]);

    assert!(deleted.contains("workpot.db"), "{deleted}");
    assert_eq!(serving_pid(&home), pid);
    assert_eq!(succeed(&home, &["repo", "list"]), "");
}

#[test]
fn commands_that_need_no_catalog_start_no_service() {
    let home = Home::new();
    for args in [
        &["--version"][..],
        &["--help"],
        &["list", "--help"],
        &["settings", "init"],
        &["settings", "--add-comments"],
        &["db", "reset"],
        &["serve", "--stop"],
    ] {
        succeed(&home, args);
        assert!(!home.socket().exists(), "{args:?}");
        assert!(!home.lock_is_held(), "{args:?}");
        assert!(!home.data_dir().join("service.log").exists(), "{args:?}");
    }
}

#[test]
fn program_can_be_reached_through_a_link() {
    let home = Home::new();
    let link = home.path().join("bin/workpot");
    fs::create_dir_all(link.parent().expect("parent")).expect("mkdir");
    let direct = home.command(&["list"]);
    symlink(direct.get_program(), &link).expect("symlink");

    let mut linked = Command::new("bin/workpot");
    linked.arg("list").current_dir(home.path());
    for (name, value) in direct.get_envs() {
        if let Some(value) = value {
            linked.env(name, value);
        }
    }
    assert!(output(linked).status.success());

    serving_pid(&home);
}

#[test]
fn large_service_log_starts_afresh() {
    let home = Home::new();
    let log = home.data_dir().join("service.log");
    fs::create_dir_all(home.data_dir()).expect("mkdir");
    fs::write(&log, vec![b'x'; 5 * 1024 * 1024 + 1]).expect("log");

    succeed(&home, &["list"]);

    let content = home.service_log();
    assert!(!content.contains("xxx") && content.contains("listens on"));
}
