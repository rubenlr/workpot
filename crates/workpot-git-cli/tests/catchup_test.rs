//! `git catchup` as git and a shell run it.

#[path = "../../workpot-git/tests/common/mod.rs"]
mod common;

use assert_cmd::Command;
use common::{Fixture, REPO_ENV, environment};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;

fn catchup(repo: &Fixture) -> Command {
    let mut command = Command::cargo_bin("git-catchup").expect("binary");
    for name in REPO_ENV {
        command.env_remove(name);
    }
    command.envs(environment(repo.dir.path()));
    command.current_dir(&repo.work);
    command
}

/// Exit code, stdout, stderr.
fn run(command: &mut Command) -> (i32, String, String) {
    let output = command.output().expect("run");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (
        output.status.code().expect("code"),
        text(&output.stdout),
        text(&output.stderr),
    )
}

fn report(stdout: &str) -> Value {
    serde_json::from_str(stdout).expect("json")
}

/// The current branch `feat`, pushed, with `main` one commit ahead on the remote.
fn behind() -> Fixture {
    let repo = Fixture::new();
    repo.git(&["switch", "-q", "-c", "feat", "main"]);
    repo.commit("mine");
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    main_moves(&repo, "base", "b");
    repo
}

fn main_moves(repo: &Fixture, file: &str, text: &str) {
    let root = repo.dir.path();
    let other = root.join("other");
    if !other.exists() {
        repo.git_in(root, &["clone", "-q", "remote.git", "other"]);
    }
    fs::write(other.join(file), text).expect("write");
    repo.git_in(&other, &["add", "--", file]);
    repo.git_in(&other, &["commit", "-q", "-m", file]);
    repo.git_in(&other, &["push", "-q", "origin", "main"]);
}

fn hook(repo: &Fixture, name: &str, body: &str) {
    let path = repo.work.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().expect("folder")).expect("hooks");
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

fn head(repo: &Fixture) -> String {
    repo.git(&["rev-parse", "HEAD"])
}

#[test]
fn says_what_it_did_and_pushes_when_asked() {
    let repo = behind();

    let (code, stdout, stderr) = run(catchup(&repo).arg("--push"));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "feat\n  merged origin/main\n  pushed\n");
    assert_eq!(
        repo.git_in(&repo.remote, &["rev-parse", "feat"]),
        head(&repo)
    );
}

#[test]
fn a_dry_run_shows_the_plan_and_changes_nothing() {
    let repo = behind();
    let start = head(&repo);

    let (code, stdout, stderr) = run(catchup(&repo).args(["--dry-run", "--push"]));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        "feat\n  would merge origin/main\n  would push to origin\n"
    );
    assert_eq!(head(&repo), start);
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_skipped_branch_says_why_and_exits_with_1() {
    let repo = behind();
    fs::write(repo.work.join("mine"), "changed").expect("write");

    let (code, stdout, _) = run(&mut catchup(&repo));
    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        "skipped feat: there are changes that are not committed: mine; commit or stash them first\n"
    );

    let (code, stdout, _) = run(catchup(&repo).args(["--json", "--dry-run"]));
    assert_eq!(code, 1);
    assert_eq!(report(&stdout)["skipped"]["reason"], "changed");
}

#[test]
fn json_has_every_key() {
    let repo = behind();
    let start = head(&repo);

    let (code, stdout, stderr) = run(catchup(&repo).arg("--json"));

    assert_eq!(code, 0, "{stderr}");
    let commit = repo.git(&["rev-parse", "origin/main"]);
    assert_eq!(
        report(&stdout),
        json!({
            "schema": 1,
            "status": "done",
            "branch": "feat",
            "start": start,
            "head": head(&repo),
            "steps": [{
                "source": "base",
                "name": "origin/main",
                "ref": "refs/remotes/origin/main",
                "commit": commit,
                "fast_forward": false,
                "done": true,
            }],
            "notes": [],
            "skipped": null,
            "failure": null,
            "push": {"status": "not-asked", "reason": null},
            "settle": [],
            "unfetched": [],
        })
    );
}

#[test]
fn exit_codes_say_why_nothing_was_done() {
    let repo = behind();
    for arguments in [["--no-fetch", "--push"], ["--push", "--force"]] {
        let (code, stdout, _) = run(catchup(&repo).args(arguments));
        assert_eq!((code, stdout.as_str()), (2, ""), "{arguments:?}");
    }

    repo.git(&["switch", "-q", "main"]);
    let (code, stdout, _) = run(&mut catchup(&repo));
    assert_eq!(
        (code, stdout.as_str()),
        (4, "skipped main: it is protected\n")
    );

    repo.git(&["switch", "-q", "feat"]);
    repo.git(&["config", "branch.feat.base", "nothing"]);
    repo.git(&["config", "--add", "branch.feat.base", "main"]);
    let (code, _, stderr) = run(&mut catchup(&repo));
    assert_eq!(code, 3, "{stderr}");
    assert!(stderr.contains("does not exist"), "{stderr}");

    repo.git(&["switch", "-q", "--detach"]);
    let (code, stdout, stderr) = run(&mut catchup(&repo));
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(stderr.contains("HEAD is detached"), "{stderr}");
}

#[test]
fn a_user_without_a_name_stops_before_anything() {
    let repo = behind();
    let mut command = catchup(&repo);
    for name in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
        command.env_remove(name);
    }

    let (code, stdout, stderr) = run(&mut command);

    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(stderr.contains("git config user.name"), "{stderr}");
}

#[test]
fn a_remote_that_cannot_be_fetched_is_warned_about_and_not_pushed_to() {
    let repo = behind();
    repo.git(&["fetch", "-q", "origin"]);
    repo.git(&["config", "remote.origin.url", "../nowhere.git"]);

    let (code, stdout, stderr) = run(catchup(&repo).arg("--push"));

    assert_eq!(code, 1);
    assert!(stderr.contains("cannot fetch origin"), "{stderr}");
    assert_eq!(
        stdout,
        "feat\n  merged origin/main\n  not pushed: origin could not be fetched\n"
    );
}

#[test]
fn a_failed_merge_says_where_the_branch_is() {
    let repo = behind();
    let start = head(&repo);
    hook(&repo, "pre-merge-commit", "echo no dependencies; exit 1");

    let (code, stdout, stderr) = run(&mut catchup(&repo));

    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        format!(
            "failed feat while merging origin/main: git merge failed\n  it is back at {start}, where it started\n"
        )
    );
    assert!(stderr.contains("no dependencies"), "{stderr}");
    assert_eq!(head(&repo), start);
}

/// The command in a process group of its own, so that a hook can signal all of it, as a terminal
/// does with Ctrl-C.
fn in_a_group(repo: &Fixture) -> std::process::Command {
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("git-catchup"));
    common::isolate(&mut command, repo.dir.path());
    command.current_dir(&repo.work).process_group(0);
    command
}

/// The two ends of a terminal.
fn pseudo_terminal() -> (fs::File, fs::File) {
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("pty");
    grantpt(&master).expect("grant");
    unlockpt(&master).expect("unlock");
    let name = ptsname(&master, Vec::new()).expect("name");
    let terminal = rustix::fs::open(
        name.as_c_str(),
        rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY,
        rustix::fs::Mode::empty(),
    )
    .expect("terminal");
    (master.into(), terminal.into())
}

fn assert_stopped_at_the_start(repo: &Fixture, start: &str, output: &std::process::Output) {
    assert_eq!(output.status.signal(), Some(2), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("it is back at"), "{output:?}");
    assert_eq!(head(repo), start);
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert!(!Path::new(&repo.work.join(".git/MERGE_HEAD")).exists());
}

/// At a terminal, git and the hooks get the signal too.
#[test]
fn ctrl_c_during_a_merge_takes_the_branch_back() {
    let repo = behind();
    let start = head(&repo);
    // The signal goes to the group of git, which is that of the command. The hook outlives it,
    // so that macOS goes on to deliver it to the others.
    hook(
        &repo,
        "pre-merge-commit",
        "trap : INT; kill -INT -$(ps -o pgid= -p $PPID | tr -d ' '); sleep 1",
    );
    let (_master, terminal) = pseudo_terminal();

    let output = in_a_group(&repo).stdin(terminal).output().expect("run");

    assert_stopped_at_the_start(&repo, &start, &output);
}

/// The signal reaches the command alone, and git goes on: what it made is taken back afterwards.
#[test]
fn a_signal_while_git_merges_takes_the_branch_back() {
    let repo = behind();
    let start = head(&repo);
    hook(
        &repo,
        "pre-merge-commit",
        "kill -INT $(ps -o ppid= -p $PPID); sleep 0.2",
    );

    let output = in_a_group(&repo)
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run");

    assert_stopped_at_the_start(&repo, &start, &output);
}

#[test]
fn works_as_a_git_command_from_another_folder() {
    let repo = behind();

    let (code, stdout, stderr) =
        run(catchup(&repo)
            .current_dir(repo.dir.path())
            .args(["-C", "work", "--dry-run"]));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(stdout, "feat\n  would merge origin/main\n");
}
