//! Commands as clients of the service: they start it, share it and explain what is wrong with it.

mod common;

use common::{Home, answer_clients, kill, output, wait_for, write_script};
use rustix::fs::{Mode, OFlags};
use std::fs;
use std::io::Read;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};
use workpot_service::{Client, ServiceLock};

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

/// Asks `glab` for the repos of a group.
fn add_remote(home: &Home) -> Command {
    let clones = home.path().join("clones").display().to_string();
    let source = ["acme/platform", "--provider", "gitlab"];
    let place = ["--host", "git.example.com", "--clone-root", &clones];
    home.command(&[&["remotes", "add"][..], &source, &place].concat())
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
    let providers = home.path().join("cli");
    let seen = home.path().join("git-dir");
    let report = format!(
        "#!/bin/sh\nprintf %s \"${{GIT_DIR-unset}}\" > '{}'\n",
        seen.display()
    );
    write_script(&providers.join("glab"), &report);
    let workpot = home.command(&["list"]);

    // A script that holds a file open for its commands, as `flock 9` does.
    let mut script = Command::new("sh");
    script
        .args(["-c", r#""$0" list 9>"$1""#])
        .arg(workpot.get_program())
        .arg(&pipe)
        .env("GIT_DIR", "/nonexistent")
        .env("WORKPOT_CLI_DIR", &providers)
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
    // It would be about the repo of the hook that ran the command.
    output(add_remote(&home));
    assert_eq!(fs::read_to_string(&seen).expect("git dir"), "unset");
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
    let mut add = add_remote(&home);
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
fn command_that_cannot_wait_for_an_earlier_service_says_what_to_do() {
    let home = Home::new();
    fs::create_dir_all(home.data_dir()).expect("mkdir");
    let stopping = ServiceLock::try_acquire(&home.data_dir().join("workpot.lock")).expect("lock");
    assert!(stopping.is_some());

    let message = fail_in(&home, home.path(), &["list"]);

    assert!(message.contains("did not start within 5"), "{message}");
    assert!(message.contains("still stopping, try again"), "{message}");
    drop(stopping);
    // The service of that command has gone on waiting, and serves the next one.
    wait_for("the service to take over", || home.hello().is_ok());
    let pid = serving_pid(&home);
    succeed(&home, &["list"]);
    assert_eq!(serving_pid(&home), pid);
}

#[test]
fn sync_shows_what_the_service_could_not_do() {
    let home = Home::new();
    let root = home.path().join("root");
    let gone = home.path().join("gone");
    let repo = root.join("sample");
    for directory in [&root, &gone] {
        fs::create_dir(directory).expect("mkdir");
    }
    git_init(&repo);
    let mut git = Command::new("git");
    workpot_core::infra::git::scrub_git_env(&mut git);
    git.arg("-C").arg(&repo).args(["remote", "add", "origin"]);
    let added = git.arg(home.path().join("no-remote")).status();
    assert!(added.expect("git").success());
    succeed(&home, &["roots", "add", "gone"]);
    let mut add = home.command(&["roots", "add", "root"]);
    add.current_dir(home.path());
    let added = output(add);
    assert_eq!(stdout(&added), "watch root added: root\n");
    assert!(
        stderr(&added).starts_with("warning: fetch failed for "),
        "{added:?}"
    );
    fs::remove_dir(&gone).expect("rmdir");

    for args in [&["sync"][..], &["sync", "local"]] {
        let output = home.output(args);

        assert!(output.status.success(), "{output:?}");
        let message = stderr(&output);
        for part in [
            "warning: skip watch root ",
            "warning: fetch failed for ",
            "no-remote",
        ] {
            assert!(message.contains(part), "{args:?}: {message}");
        }
        assert_eq!(message.matches("warning: ").count(), 2, "{message}");
    }
}

#[test]
fn command_tries_again_when_the_service_has_too_many_clients() {
    let home = Home::new();
    let busy = r#"{"id":null,"error":{"code":"too_many_connections","message":"busy"}}"#;
    let broken = r#"{"id":1,"error":{"code":"internal","message":"disk full"}}"#;
    let service = answer_clients(&home, vec![vec![busy], vec![busy], vec![broken]]);

    let message = fail_in(&home, home.path(), &["list"]);

    assert_eq!(message, "failed to open workpot: disk full\n");
    service.join().expect("service");
    assert!(!home.data_dir().exists(), "started a service beside it");
}

#[test]
fn older_service_without_the_method_is_named_with_the_way_to_restart_it() {
    let home = Home::new();
    let hello =
        r#"{"id":1,"result":{"service_version":"0.0.1","protocol":1,"pid":1,"started_at":0}}"#;
    let unknown = concat!(
        r#"{"id":2,"error":{"code":"unknown_method","#,
        r#""message":"workpot service 0.0.1 has no method \"repos.push\""}}"#
    );
    let service = answer_clients(&home, vec![vec![hello, unknown]]);

    let message = fail_in(&home, home.path(), &["push", "sample"]);

    service.join().expect("service");
    for part in [
        "workpot service 0.0.1 has no method",
        "hint: the running service is an older build",
        "brew services restart workpot",
        "workpot serve --stop",
    ] {
        assert!(message.contains(part), "{message}");
    }
}

#[test]
fn service_of_another_protocol_is_named_with_the_way_to_restart_it() {
    let home = Home::new();
    let refused = concat!(
        r#"{"id":1,"error":{"code":"unsupported_protocol","message":"no","#,
        r#""service_version":"9.8.7","protocol":2}}"#
    );
    let service = answer_clients(&home, vec![vec![refused]; 2]);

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

/// It ignores the parameter, so its answer looks like that of a sync that had nothing to delete.
#[test]
fn older_service_that_ignores_prune_local_is_no_success() {
    const HELLO: &str =
        r#"{"id":1,"result":{"service_version":"0.0.1","protocol":1,"pid":7,"started_at":1}}"#;
    const REMOTE: &str = r#"{"id":2,"result":{"sources":1,"skipped_ttl":0,"indexed":1,"added":0,"gone":1,"cloned":0,"pruned":0,"errors":0,"source_errors":[]}}"#;
    const FULL: &str = r#"{"id":2,"result":{"remote":{"sources":1,"skipped_ttl":0,"indexed":1,"added":0,"gone":1,"cloned":0,"pruned":0,"errors":0,"source_errors":[]},"local":{"added":0,"removed":0,"skipped":0,"git_refreshed":0,"git_errors":0,"warnings":[]}}}"#;
    for (args, answer) in [
        (&["sync", "remote", "--prune-local"][..], REMOTE),
        (&["sync", "--prune-local"], FULL),
    ] {
        let home = Home::new();
        let service = answer_clients(&home, vec![vec![HELLO, answer]]);

        let message = fail_in(&home, home.path(), args);

        assert!(
            message.contains("--prune-local was ignored: the running service is an older build"),
            "{message}"
        );
        assert!(message.contains("workpot serve --stop"), "{message}");
        service.join().expect("service");
    }
}

#[test]
fn prune_local_does_not_claim_that_there_was_nothing_when_it_could_not_look() {
    const HELLO: &str =
        r#"{"id":1,"result":{"service_version":"0.0.1","protocol":1,"pid":7,"started_at":1}}"#;
    const REMOTE: &str = r#"{"id":2,"result":{"sources":1,"skipped_ttl":0,"indexed":1,"added":0,"gone":1,"cloned":0,"pruned":0,"errors":1,"source_errors":[{"source":"acme","message":"no answer"}],"prune_local":{"deleted":[],"missing":[],"kept":[]}}}"#;
    let home = Home::new();
    let service = answer_clients(&home, vec![vec![HELLO, REMOTE]]);

    let output = home.output(&["sync", "remote", "--prune-local"]);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.ends_with("found no local clone of a deleted repo, but not everything went well\n"),
        "{stdout}"
    );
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
fn repo_counts_as_opened_once_the_editor_has_started() {
    let home = Home::new();
    git_init(&home.path().join("sample"));
    succeed(&home, &["repo", "add", "sample"]);
    let opened_with = |launch_cmd: &str| {
        succeed(&home, &["serve", "--stop"]);
        fs::write(
            home.config_file(),
            format!("launch_cmd = \"{launch_cmd}\"\n"),
        )
        .expect("config");
        let opened = output(home.command(&["open", "sample"]));
        let mut client = Client::connect(&home.socket()).expect("connect");
        let repos = client.list_repos().expect("repos");
        (opened.status.code(), repos[0].last_opened_at.is_some())
    };

    assert_eq!(opened_with("/nonexistent/editor {path}"), (Some(2), false));
    assert_eq!(opened_with("/usr/bin/true {path}"), (Some(0), true));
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
