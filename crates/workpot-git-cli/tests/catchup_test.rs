//! `git catchup` as git and a shell run it.

#[path = "../../workpot-git/tests/common/mod.rs"]
mod common;

use assert_cmd::Command;
use common::{Fixture, REPO_ENV, environment};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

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
        "skipped feat: there are changes that are not committed; commit or stash them first:\n  mine\n"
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
    with_signals(&mut command, libc::SIG_DFL);
    command
}

/// Start `command` with these signals at their default, or ignored as `nohup` leaves them:
/// what the tests were started with must not count.
fn with_signals(command: &mut std::process::Command, action: libc::sighandler_t) {
    // SAFETY: `signal` is safe after a fork, and nothing is allocated.
    unsafe {
        command.pre_exec(move || {
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                libc::signal(signal, action);
            }
            Ok(())
        });
    }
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

fn assert_stopped_at_the_start(
    repo: &Fixture,
    start: &str,
    signal: i32,
    output: &std::process::Output,
) {
    assert_eq!(output.status.signal(), Some(signal), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("it is back at"), "{output:?}");
    assert_eq!(head(repo), start);
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert!(!Path::new(&repo.work.join(".git/MERGE_HEAD")).exists());
}

/// At a terminal, git and the hooks get the signal too. `SIGHUP` is what a terminal that is
/// closed sends.
#[test]
fn ctrl_c_or_a_hangup_during_a_merge_takes_the_branch_back() {
    // Before the merge is made, and after: `git merge` ends with an error then too.
    for (name, signal) in [("INT", libc::SIGINT), ("HUP", libc::SIGHUP)] {
        for during in ["pre-merge-commit", "post-merge"] {
            let repo = behind();
            let start = head(&repo);
            // The signal goes to the group of git, which is that of the command. The hook
            // outlives it, so that macOS goes on to deliver it to the others.
            hook(
                &repo,
                during,
                &format!(
                    "trap : {name}; kill -{name} -$(ps -o pgid= -p $PPID | tr -d ' '); sleep 1"
                ),
            );
            let (_master, terminal) = pseudo_terminal();

            let output = in_a_group(&repo).stdin(terminal).output().expect("run");

            assert_stopped_at_the_start(&repo, &start, signal, &output);
        }
    }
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
        .stdin(Stdio::null())
        .output()
        .expect("run");

    assert_stopped_at_the_start(&repo, &start, libc::SIGINT, &output);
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

/// Waits for what goes on after the command has ended.
fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{path:?} did not appear");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_second_ctrl_c_ends_at_once() {
    let repo = behind();
    let ended = repo.dir.path().join("hook-ended");
    hook(
        &repo,
        "pre-merge-commit",
        &format!(
            "pid=$(ps -o ppid= -p $PPID); kill -INT $pid; sleep 0.3; kill -INT $pid; sleep 0.3; \
             : >'{}'; exit 1",
            ended.display()
        ),
    );

    let output = in_a_group(&repo)
        .stdin(Stdio::null())
        .output()
        .expect("run");

    assert_eq!(output.status.signal(), Some(2), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    wait_for(&ended);
}

/// As with `git catchup --push | head -1`: nobody reads what is said.
#[test]
fn a_reader_that_goes_away_does_not_stop_the_run() {
    for arguments in [&["--push"][..], &["--push", "--json"]] {
        let repo = behind();
        // Says something on the way, and leaves the time to close the pipes.
        hook(&repo, "pre-merge-commit", "sleep 0.3; echo checked");
        let mut command = in_a_group(&repo);
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().expect("run");
        drop(child.stdout.take());
        drop(child.stderr.take());

        let status = child.wait().expect("wait");

        assert_eq!(status.code(), Some(0), "{arguments:?}: {status:?}");
        assert_eq!(
            repo.git_in(&repo.remote, &["rev-parse", "feat"]),
            head(&repo)
        );
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
    }
}

/// Fails with exit code 1, says `message`, and prints nothing on stdout.
fn assert_stops(command: &mut Command, message: &str) {
    let (code, stdout, stderr) = run(command);
    assert_eq!((code, stdout.as_str()), (1, ""), "{stderr}");
    assert!(stderr.contains(message), "{stderr}");
}

#[test]
fn a_repository_that_cannot_be_judged_stops_and_names_the_fix() {
    let repo = behind();
    let root = repo.dir.path();
    let url = format!("file://{}", repo.remote.display());
    repo.git_in(root, &["clone", "-q", "--depth=1", &url, "shallow"]);
    assert_stops(
        catchup(&repo).current_dir(root.join("shallow")),
        "git fetch --unshallow",
    );

    repo.git_in(&repo.remote, &["symbolic-ref", "HEAD", "refs/heads/none"]);
    repo.git_in(&repo.remote, &["branch", "-q", "-m", "main", "trunk"]);
    repo.git(&["remote", "set-head", "origin", "--delete"]);
    assert_stops(&mut catchup(&repo), "git config --add workpot-git.target");

    repo.git(&["remote", "remove", "origin"]);
    assert_stops(&mut catchup(&repo), "git remote add origin");
}

#[test]
fn a_git_that_is_too_old_stops_and_names_the_version() {
    let repo = behind();
    let stubs = repo.dir.path().join("stubs");
    fs::create_dir(&stubs).expect("folder");
    let git = stubs.join("git");
    fs::write(&git, "#!/bin/sh\necho git version 2.38.5\n").expect("write");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).expect("chmod");

    assert_stops(
        catchup(&repo).env("PATH", &stubs),
        "git 2.38.5 is too old: version 2.39 or newer is needed",
    );
}

#[test]
fn a_base_behind_another_is_noted_and_is_no_failure() {
    let repo = behind();
    repo.git(&["push", "-q", "origin", "feat~1:refs/heads/release/2.0"]);
    repo.git(&["fetch", "-q", "origin"]);
    repo.git(&["config", "branch.feat.base", "release/2.0"]);
    repo.git(&["config", "--add", "branch.feat.base", "main"]);
    repo.git(&[
        "switch",
        "-q",
        "-c",
        "release/2.0",
        "--track",
        "origin/release/2.0",
    ]);
    repo.commit("fix");
    repo.git(&["push", "-q", "origin", "release/2.0"]);
    repo.git(&["switch", "-q", "feat"]);

    let (code, stdout, stderr) = run(&mut catchup(&repo));

    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(stderr.contains("note: "), "{stderr}");
    assert!(stderr.contains("1 commit"), "{stderr}");
}

#[test]
fn a_branch_without_an_own_upstream_is_caught_up_and_not_pushed() {
    let repo = behind();
    repo.git(&["branch", "--unset-upstream"]);

    let (code, stdout, stderr) = run(catchup(&repo).args(["--push", "--json"]));

    assert_eq!(code, 1, "{stderr}");
    let report = report(&stdout);
    assert_eq!(report["status"], "done");
    assert_eq!(report["push"]["status"], "not-pushed");
    assert!(report["push"]["reason"].as_str().is_some(), "{report}");
}

/// The exit code and the report of `--json` with these arguments.
fn json_of(repo: &Fixture, arguments: &[&str]) -> (i32, Value) {
    let (code, stdout, stderr) = run(catchup(repo).arg("--json").args(arguments));
    assert!(!stdout.is_empty(), "{stderr}");
    (code, report(&stdout))
}

#[test]
fn json_says_what_happened_with_the_push() {
    let repo = behind();
    let (code, planned) = json_of(&repo, &["--dry-run", "--push"]);
    assert_eq!((code, &planned["status"]), (0, &json!("planned")));
    assert_eq!(
        planned["push"],
        json!({"status": "planned", "reason": null})
    );
    assert_eq!(planned["steps"][0]["done"], false);

    hook(&repo, "pre-push", "exit 1");
    let (code, failed) = json_of(&repo, &["--push"]);
    assert_eq!((code, &failed["status"]), (1, &json!("done")));
    assert_eq!(
        failed["push"],
        json!({"status": "failed", "reason": "git push failed"})
    );

    hook(&repo, "pre-push", "exit 0");
    let (code, pushed) = json_of(&repo, &["--push"]);
    assert_eq!(code, 0);
    assert_eq!(pushed["push"], json!({"status": "pushed", "reason": null}));

    let (code, current) = json_of(&repo, &["--push"]);
    assert_eq!(code, 0);
    assert_eq!(
        current["push"],
        json!({"status": "up-to-date", "reason": null})
    );
}

#[test]
fn json_says_why_a_step_failed_and_where_the_branch_is() {
    let repo = behind();
    let start = head(&repo);
    hook(&repo, "pre-merge-commit", "exit 1");

    let (code, back) = json_of(&repo, &["--push"]);

    assert_eq!(code, 1);
    assert_eq!(back["status"], "failed");
    assert_eq!(back["head"], json!(start));
    assert_eq!(back["steps"][0]["done"], false);
    assert_eq!(back["push"]["status"], "not-pushed");
    assert_eq!(
        back["failure"],
        json!({
            "with": "origin/main",
            "message": "git merge failed",
            "restored": true,
            "left": null,
            "changed": [],
        })
    );

    hook(&repo, "pre-merge-commit", "exit 0");
    hook(&repo, "post-merge", "git commit -q --allow-empty -m bump");
    let (code, left) = json_of(&repo, &[]);
    assert_eq!(code, 1);
    assert_eq!(left["head"], Value::Null);
    assert_eq!(left["failure"]["restored"], false);
    assert_eq!(
        left["failure"]["left"],
        "something else moved HEAD while it was caught up"
    );
}

/// A commit arrives while the remote is fetched: what was looked at is not what there is.
#[test]
fn a_repository_that_changes_under_the_run_is_left_as_it_is() {
    for json in [false, true] {
        let repo = behind();
        let once = repo.dir.path().join("once");
        hook(
            &repo,
            "reference-transaction",
            &format!(
                "[ \"$1\" = committed ] && [ ! -e '{0}' ] || exit 0\n: >'{0}'\n\
                 git commit -q --allow-empty -m since",
                once.display()
            ),
        );
        let mut command = catchup(&repo);
        if json {
            command.arg("--json");
        }

        let (code, stdout, stderr) = run(&mut command);

        assert_eq!(code, 1, "{stderr}");
        assert_eq!(repo.git(&["log", "-1", "--format=%s"]), "since");
        if json {
            let report = report(&stdout);
            assert_eq!(report["status"], "stale", "{report}");
            assert_eq!(report["head"], Value::Null);
            assert_eq!(report["failure"], Value::Null);
        } else {
            assert_eq!(
                stdout,
                "failed feat: the repository changed since it was looked at\n  \
                 nothing was changed by this run\n"
            );
        }
    }
}

fn part<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let rest = text.split_once(start).expect(start).1;
    rest.split_once(end).expect(end).0
}

/// Every second piece between `mark`s: what is quoted by them.
fn quoted(text: &str, mark: char) -> BTreeSet<&str> {
    text.split(mark).skip(1).step_by(2).collect()
}

#[test]
fn docs_and_code_name_the_same_json_keys_and_values() {
    let docs = include_str!("../../../docs/git-commands.md");
    let docs = docs.split_once("\n## `git catchup`").expect("section").1;
    let docs = part(docs, "\n### JSON", "\n### Exit codes");
    let code = include_str!("../src/bin/git-catchup/report.rs");
    let row = |key: &str| part(docs, &format!("\n| {key} |"), "\n");
    let written = |start: &str, end: &str| quoted(part(code, start, end), '"');

    let mut status = written("let (status, head)", "let failure");
    status.remove("");
    assert_eq!(quoted(row("`status`"), '`'), status);
    let mut reasons = quoted(part(row("`skipped`"), "`reason` is ", " |"), '`');
    assert_eq!(reasons, written("fn reason", "\n}\n"));
    reasons = quoted(part(row("`push`"), "`status` (", ")"), '`');
    assert_eq!(reasons, written("fn push_status", "\n    }\n"));
    assert_eq!(
        quoted(part(row("`notes`"), "`note` (", ")"), '`'),
        written("fn noted", "Noted {\n        note,")
    );
    assert_eq!(
        quoted(part(row("`steps`"), "`source` (", ")"), '`'),
        written("source: match", "},")
    );

    // Why a branch of `--all` is left alone, and the keys around the branches.
    let all = include_str!("../src/bin/git-catchup/all.rs");
    let why = quoted(part(all, "fn why", "\n}\n"), '"');
    // The words for text have spaces, or are the value itself.
    let left: BTreeSet<&str> = why.into_iter().filter(|word| !word.contains(' ')).collect();
    assert_eq!(
        quoted(part(row("`left_alone`"), "`reason` (", ")"), '`'),
        left
    );
    for field in part(all, "struct All", "fn left(")
        .lines()
        .filter_map(|line| line.strip_prefix("    "))
        .filter_map(|line| line.split_once(':'))
    {
        let documented = docs.contains(&format!("`{}`", field.0));
        assert!(documented, "{} is not in the docs", field.0);
    }

    // And the docs name no key that the code does not write.
    let keys = docs
        .lines()
        .filter(|line| line.starts_with("| `"))
        .filter_map(|line| line.split('|').nth(1))
        .flat_map(|cell| quoted(cell, '`'));
    for key in keys {
        let field = format!("\n    {key}: ");
        let written = code.contains(&field) || all.contains(&field);
        assert!(written, "{key} is not written");
    }

    // Every key of every object.
    let named: BTreeSet<&str> = docs
        .lines()
        .filter(|line| line.starts_with("| `"))
        .flat_map(|line| quoted(line, '`'))
        .collect();
    let structs = part(code, "struct Document", "fn merge(");
    for field in structs.lines().filter_map(|line| line.strip_prefix("    ")) {
        let Some((name, _)) = field.split_once(':') else {
            continue;
        };
        let name = if name == "refname" { "ref" } else { name };
        // The keys of `settle` are those of `git base`.
        if !["branch", "base", "command", "adds"].contains(&name) {
            assert!(named.contains(name), "{name} is not in the docs");
        }
    }
}

/// The kernel and the shell can both send `SIGHUP`: the second one waits too.
#[test]
fn a_second_hangup_waits_too() {
    let repo = behind();
    let start = head(&repo);
    hook(
        &repo,
        "pre-merge-commit",
        "pid=$(ps -o ppid= -p $PPID); kill -HUP $pid; sleep 0.3; kill -HUP $pid; sleep 0.3",
    );

    let output = in_a_group(&repo)
        .stdin(Stdio::null())
        .output()
        .expect("run");

    assert_stopped_at_the_start(&repo, &start, libc::SIGHUP, &output);
}

/// As under `nohup`, and as a background job of a script.
#[test]
fn a_signal_that_is_ignored_stays_ignored() {
    for name in ["HUP", "INT", "TERM"] {
        let repo = behind();
        hook(
            &repo,
            "pre-merge-commit",
            &format!("kill -{name} $(ps -o ppid= -p $PPID); sleep 0.2"),
        );
        let (_master, terminal) = pseudo_terminal();
        let mut command = in_a_group(&repo);
        with_signals(&mut command, libc::SIG_IGN);

        let output = command.stdin(terminal).output().expect("run");

        assert_eq!(output.status.code(), Some(0), "{name}: {output:?}");
        assert_eq!(
            repo.git(&["log", "-1", "--format=%s"]),
            "Merge remote-tracking branch 'origin/main' into feat"
        );
    }
}

/// Every write to it fails then. No signal comes, as when `SIGHUP` is ignored.
#[test]
fn a_terminal_that_is_gone_does_not_stop_the_run() {
    let repo = behind();
    let (ready, gone) = (repo.dir.path().join("ready"), repo.dir.path().join("gone"));
    hook(
        &repo,
        "pre-merge-commit",
        &format!(
            ": >'{}'; while [ ! -e '{}' ]; do sleep 0.02; done; echo checked",
            ready.display(),
            gone.display()
        ),
    );
    let (master, terminal) = pseudo_terminal();
    let other = || terminal.try_clone().expect("terminal");
    let mut command = in_a_group(&repo);
    command
        .arg("--push")
        .stdin(other())
        .stdout(other())
        .stderr(other());
    let mut child = command.spawn().expect("run");
    // The command and the test hold no end of the terminal once it is closed.
    drop(command);
    drop(terminal);
    wait_for(&ready);
    drop(master);
    fs::write(&gone, "").expect("write");

    child.wait().expect("wait");

    assert_eq!(
        repo.git_in(&repo.remote, &["rev-parse", "feat"]),
        head(&repo)
    );
    assert_eq!(repo.git(&["status", "--porcelain"]), "");
    assert!(!repo.work.join(".git/MERGE_HEAD").exists());
}

#[test]
fn rebase_says_what_it_did_and_needs_the_lease_to_push() {
    let repo = behind();
    let start = head(&repo);

    let (code, stdout, _) = run(catchup(&repo).args(["--rebase", "--push"]));
    assert_eq!(code, 1);
    assert_eq!(
        stdout,
        "skipped feat: the rebase rewrites commits that origin/feat has; add --force-with-lease to push them, or leave out --push\n"
    );
    assert_eq!(head(&repo), start);

    let (code, stdout, stderr) =
        run(catchup(&repo).args(["--rebase", "--push", "--force-with-lease", "--dry-run"]));
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        "feat\n  would rebase onto origin/main (1 commit)\n  would push to origin with --force-with-lease\n"
    );
    assert_eq!(head(&repo), start);

    let (code, stdout, stderr) =
        run(catchup(&repo).args(["--rebase", "--push", "--force-with-lease"]));
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        "feat\n  rebased onto origin/main (1 commit)\n  pushed\n"
    );
    assert_eq!(
        repo.git_in(&repo.remote, &["rev-parse", "feat"]),
        head(&repo)
    );
}

#[test]
fn json_of_a_rebase_has_its_own_keys() {
    let repo = behind();
    let fork = repo.git(&["rev-parse", "main"]);
    let mine = head(&repo);

    let (code, stdout, stderr) = run(catchup(&repo).args(["--rebase", "--json"]));

    assert_eq!(code, 0, "{stderr}");
    let report = report(&stdout);
    assert_eq!(report["status"], "done");
    assert_eq!(report["left_out"], json!([]));
    assert_eq!(report["steps"][0]["fork"], fork);
    assert_eq!(report["steps"][0]["replay"], json!([mine]));
}

#[test]
fn a_lease_without_a_push_or_a_rebase_is_wrong_usage() {
    let repo = behind();
    for args in [
        vec!["--force-with-lease"],
        vec!["--rebase", "--force-with-lease"],
        vec!["--push", "--force-with-lease"],
    ] {
        let (code, _, stderr) = run(catchup(&repo).args(&args));
        assert_eq!(code, 2, "{args:?}: {stderr}");
    }
}

#[test]
fn a_conflict_after_a_parent_landed_suggests_a_rebase() {
    let repo = Fixture::new();
    repo.git(&["switch", "-q", "-c", "parent", "main"]);
    fs::write(repo.work.join("shared"), "one\n").expect("write");
    repo.git(&["add", "shared"]);
    repo.git(&["commit", "-q", "-m", "p1"]);
    repo.git(&["push", "-q", "-u", "origin", "parent"]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    fs::write(repo.work.join("shared"), "two\n").expect("write");
    repo.git(&["commit", "-q", "-am", "c1"]);
    main_moves(&repo, "shared", "one\n");

    let (code, stdout, stderr) = run(catchup(&repo).arg("--dry-run"));

    assert_eq!(code, 1, "{stderr}");
    assert_eq!(
        stdout,
        "skipped feat: merging origin/main has conflicts; parent has landed, so merge origin/main by hand, or try `git catchup --rebase`:\n  shared\n"
    );

    let (code, stdout, stderr) = run(catchup(&repo).arg("--rebase"));
    assert_eq!(code, 0, "{stdout}{stderr}");
    assert_eq!(repo.git(&["log", "--format=%s", "origin/main..HEAD"]), "c1");
    assert!(stdout.contains("left out"), "{stdout}");
}

/// At a terminal `git rebase` gets the signal too, and stops in the middle.
#[test]
fn ctrl_c_or_a_hangup_during_a_rebase_takes_the_branch_back() {
    let signals = [
        ("INT", libc::SIGINT),
        ("TERM", libc::SIGTERM),
        ("HUP", libc::SIGHUP),
    ];
    for (name, signal) in signals {
        for during in ["prepare-commit-msg", "post-rewrite"] {
            let repo = behind();
            repo.commit("second");
            let start = head(&repo);
            hook(
                &repo,
                during,
                &format!(
                    "trap : {name}; kill -{name} -$(ps -o pgid= -p $PPID | tr -d ' '); sleep 1"
                ),
            );
            let (_master, terminal) = pseudo_terminal();

            let output = in_a_group(&repo)
                .arg("--rebase")
                .stdin(terminal)
                .output()
                .expect("run");

            assert_stopped_at_the_start(&repo, &start, signal, &output);
            assert!(!repo.work.join(".git/rebase-merge").exists(), "{during}");
            assert_eq!(
                repo.git(&["symbolic-ref", "HEAD"]),
                "refs/heads/feat",
                "{during}"
            );
        }
    }
}

/// The signal reaches the command alone, and git finishes: what it made is taken back afterwards.
#[test]
fn a_signal_while_git_rebases_takes_the_branch_back() {
    let signals = [
        ("INT", libc::SIGINT),
        ("TERM", libc::SIGTERM),
        ("HUP", libc::SIGHUP),
    ];
    for (name, signal) in signals {
        let repo = behind();
        repo.commit("second");
        let start = head(&repo);
        // Once: a second one ends the command at once.
        let sent = repo.dir.path().join("sent");
        let sent = sent.display();
        hook(
            &repo,
            "prepare-commit-msg",
            &format!(
                "[ -e '{sent}' ] && exit 0\n: > '{sent}'\nkill -{name} $(ps -o ppid= -p $PPID); sleep 0.2"
            ),
        );

        let output = in_a_group(&repo)
            .arg("--rebase")
            .stdin(Stdio::null())
            .output()
            .expect("run");

        assert_stopped_at_the_start(&repo, &start, signal, &output);
        assert!(!repo.work.join(".git/rebase-merge").exists(), "{name}");
        assert_eq!(repo.git(&["symbolic-ref", "HEAD"]), "refs/heads/feat");
    }
}

/// `feat` with one commit, pushed, on `parent` with one commit, which the host has squashed into
/// `main` and deleted.
fn on_a_squashed_parent() -> Fixture {
    let repo = Fixture::new();
    repo.git(&["switch", "-q", "-c", "parent", "main"]);
    repo.commit("p1");
    repo.git(&["push", "-q", "-u", "origin", "parent"]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    repo.commit("mine");
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    repo.git(&["branch", "-q", "-D", "parent"]);
    // The squash: the same change, as another commit.
    main_moves(&repo, "p1", "p1");
    let other = repo.dir.path().join("other");
    repo.git_in(&other, &["commit", "-q", "--amend", "-m", "squashed"]);
    repo.git_in(&other, &["push", "-q", "--force", "origin", "main"]);
    repo.delete_on_remote("parent");
    repo
}

#[test]
fn what_a_rebase_leaves_out_is_listed_in_text_and_in_json() {
    let repo = on_a_squashed_parent();
    let left = repo.git(&["rev-parse", "HEAD^"]);
    let short = &left[..12];
    let why = "p1: of a parent that has landed";

    let (code, stdout, stderr) = run(catchup(&repo).args(["--rebase", "--dry-run"]));
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        format!(
            "feat\n  would rebase onto origin/main (1 commit)\n  would leave out {short} {why}\n"
        )
    );

    let (_, stdout, _) = run(catchup(&repo).args(["--rebase", "--dry-run", "--json"]));
    let entry = json!([{"commit": left, "subject": "p1", "reason": "finished-parent"}]);
    assert_eq!(report(&stdout)["left_out"], entry);

    let (code, stdout, stderr) = run(catchup(&repo).arg("--rebase"));
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        format!("feat\n  rebased onto origin/main (1 commit)\n  left out {short} {why}\n")
    );
}

/// Somebody else commits `file` on `feat` and pushes it.
fn they_add(repo: &Fixture, file: &str, text: &str) {
    let root = repo.dir.path();
    repo.git_in(root, &["clone", "-q", "remote.git", "theirs"]);
    let other = root.join("theirs");
    repo.git_in(&other, &["switch", "-q", "feat"]);
    fs::write(other.join(file), text).expect("write");
    repo.git_in(&other, &["add", file]);
    repo.git_in(&other, &["commit", "-q", "-m", "theirs"]);
    repo.git_in(&other, &["push", "-q", "origin", "feat"]);
}

#[test]
fn an_update_by_rebase_is_said_and_so_is_one_that_fails() {
    for (file, expected) in [
        ("other", "  updated from origin/feat by rebasing 1 commit\n"),
        (
            "local",
            "failed feat while updating from origin/feat: git rebase has conflicts:\n    local\n",
        ),
    ] {
        let repo = behind();
        they_add(&repo, file, "theirs");
        repo.commit("local");

        let (_, stdout, stderr) = run(catchup(&repo).arg("--rebase"));

        assert!(stdout.contains(expected), "{stdout}{stderr}");
    }
}

#[test]
fn a_rebase_that_fails_is_said_with_what_it_rebased_onto() {
    let repo = behind();
    main_moves_again(&repo, "mine", "theirs");

    let (code, stdout, _) = run(catchup(&repo).arg("--rebase"));

    assert_eq!(code, 1);
    assert!(
        stdout.starts_with(
            "failed feat while rebasing onto origin/main: git rebase has conflicts:\n    mine\n"
        ),
        "{stdout}"
    );
}

/// A second change of `main` on the remote.
fn main_moves_again(repo: &Fixture, file: &str, text: &str) {
    let other = repo.dir.path().join("again");
    let root = repo.dir.path();
    repo.git_in(root, &["clone", "-q", "remote.git", "again"]);
    fs::write(other.join(file), text).expect("write");
    repo.git_in(&other, &["add", file]);
    repo.git_in(&other, &["commit", "-q", "-m", file]);
    repo.git_in(&other, &["push", "-q", "origin", "main"]);
}

#[test]
fn json_names_why_a_rebase_skips_the_branch() {
    type Arrange = fn(&Fixture);
    let cases: [(&str, Arrange); 6] = [
        ("needs-lease", |_| {}),
        ("no-reflog", |repo| {
            repo.git(&["config", "core.logAllRefUpdates", "false"]);
        }),
        ("checked-out-elsewhere", |repo| {
            repo.git(&["worktree", "add", "-q", "--force", "../second", "feat"]);
        }),
        ("merge-commits", |repo| {
            repo.git(&["switch", "-q", "-c", "side", "main"]);
            repo.commit("side");
            repo.git(&["switch", "-q", "feat"]);
            repo.git(&["merge", "-q", "--no-edit", "side"]);
        }),
        ("several-bases", |repo| {
            for name in ["one", "two"] {
                repo.branch_with_commit(name);
                repo.git(&["switch", "-q", "feat"]);
                repo.git(&["config", "--add", "branch.feat.base", name]);
            }
        }),
        ("uncertain-commits", |repo| {
            repo.git(&["switch", "-q", "main"]);
            repo.git(&["branch", "-q", "-D", "feat"]);
            repo.git(&["switch", "-q", "feat"]);
        }),
    ];
    for (reason, arrange) in cases {
        let repo = behind();
        arrange(&repo);

        let (code, stdout, stderr) = run(catchup(&repo).args(["--rebase", "--push", "--json"]));

        assert_eq!(code, 1, "{reason}: {stderr}");
        let report = report(&stdout);
        assert_eq!(report["skipped"]["reason"], reason, "{stderr}");
        assert_eq!(report["push"]["status"], "not-pushed", "{reason}");
        assert_eq!(report["left_out"], json!([]), "{reason}");
    }
}

/// `one` and `two` on it, pushed; `main` is checked out and has moved on.
fn stacked() -> Fixture {
    let repo = Fixture::new();
    for (name, from) in [("one", "main"), ("two", "one")] {
        repo.git(&["switch", "-q", "-c", name, from]);
        repo.commit(name);
        repo.git(&["push", "-q", "-u", "origin", name]);
    }
    repo.git(&["switch", "-q", "main"]);
    main_moves(&repo, "base", "b");
    repo
}

#[test]
fn all_says_what_it_did_of_each_branch_and_what_it_left_out() {
    let repo = stacked();
    repo.git(&["branch", "empty", "main"]);

    let (code, stdout, stderr) = run(catchup(&repo).arg("--all"));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        stdout,
        "one\n  merged origin/main\ntwo\n  merged one\nleft out: empty (nothing that has not landed), main (protected)\n"
    );
    assert!(stderr.contains("one:"), "{stderr}");
    let (code, stdout, stderr) = run(catchup(&repo).arg("--all"));
    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.starts_with("up to date: one, two\n"), "{stdout}");
}

#[test]
fn all_exits_with_1_when_a_branch_is_skipped_and_has_json() {
    let repo = stacked();
    repo.git(&["switch", "-q", "-c", "clash", "main"]);
    fs::write(repo.work.join("base"), "mine").expect("write");
    repo.git(&["add", "base"]);
    repo.git(&["commit", "-q", "-m", "clash"]);
    repo.git(&["switch", "-q", "main"]);

    let (code, stdout, stderr) = run(catchup(&repo).args(["--all", "--dry-run", "--json"]));

    assert_eq!(code, 1, "{stderr}");
    let report = report(&stdout);
    assert_eq!(report["schema"], 1);
    assert_eq!(report["unfetched"], json!([]));
    assert_eq!(
        report["left_alone"],
        json!([{"name": "main", "reason": "protected"}])
    );
    let branches = report["branches"].as_array().expect("branches");
    let names: Vec<&str> = branches
        .iter()
        .filter_map(|b| b["branch"].as_str())
        .collect();
    assert_eq!(names, ["clash", "one", "two"]);
    assert_eq!(branches[0]["status"], "skipped");
    assert_eq!(branches[0]["skipped"]["reason"], "conflict");
    assert_eq!(branches[1]["status"], "planned");
    assert_eq!(branches[1]["worktree"], "temporary");
    assert!(branches[1].get("schema").is_none() && branches[1].get("unfetched").is_none());
}

#[test]
fn all_goes_on_with_a_detached_head_and_exits_with_1_where_one_branch_gives_4() {
    let repo = stacked();
    repo.git(&["switch", "-q", "--detach"]);
    repo.git(&["config", "branch.one.base", "gone"]);

    let (code, stdout, stderr) = run(catchup(&repo).arg("--all"));

    assert_eq!(code, 1, "{stderr}");
    assert!(stdout.contains("skipped one: it has no base"), "{stdout}");
    assert!(
        stdout.contains("skipped two: it is built on one"),
        "{stdout}"
    );
}

#[test]
fn a_signal_takes_back_the_branch_in_a_temporary_worktree_and_removes_it() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        let repo = stacked();
        let tips = repo.git(&["for-each-ref", "refs/heads"]);
        let name = match signal {
            libc::SIGINT => "INT",
            libc::SIGTERM => "TERM",
            _ => "HUP",
        };
        hook(
            &repo,
            "pre-merge-commit",
            &format!("kill -{name} $(ps -o ppid= -p $PPID); sleep 0.3"),
        );
        let (_master, terminal) = pseudo_terminal();
        let mut command = in_a_group(&repo);
        command.arg("--all");
        with_signals(&mut command, libc::SIG_DFL);

        let output = command.stdin(terminal).output().expect("run");

        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.signal(), Some(signal), "{stdout}");
        assert!(
            stdout.contains("skipped two: the run was stopped"),
            "{stdout}"
        );
        // No hook is to blame for what the user stopped.
        assert!(!stdout.contains("temporary worktree"), "{stdout}");
        assert_eq!(repo.git(&["for-each-ref", "refs/heads"]), tips);
        let listed = repo.git(&["worktree", "list"]);
        assert!(!listed.contains("workpot-git-catchup"), "{listed}");
    }
}

/// Git that a killed run had started goes on: its worktree is left to it. Once it has ended,
/// the next run removes the worktree.
#[test]
fn the_next_run_leaves_the_git_of_a_killed_run_to_end_and_then_removes_its_worktree() {
    let repo = stacked();
    let release = repo.dir.path().join("release");
    hook(
        &repo,
        "pre-merge-commit",
        &format!(
            "kill -KILL $(ps -o ppid= -p $PPID); i=0; \
             while [ ! -e '{}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done",
            release.display()
        ),
    );
    let tips = repo.git(&["for-each-ref", "refs/heads"]);
    let killed = in_a_group(&repo)
        .arg("--all")
        .stdin(Stdio::null())
        .output()
        .expect("run");
    assert_eq!(killed.status.signal(), Some(libc::SIGKILL));

    let (code, stdout, stderr) = run(catchup(&repo).args(["--all", "--json"]));

    assert_eq!(code, 1, "{stdout}{stderr}");
    let said = report(&stdout);
    assert_eq!(
        said["branches"][0]["skipped"]["reason"], "still-at-work",
        "{stdout}"
    );
    assert_eq!(said["branches"][1]["skipped"]["reason"], "built-on-skipped");
    assert_eq!(repo.git(&["for-each-ref", "refs/heads"]), tips);
    let listed = repo.git(&["worktree", "list"]);
    assert!(listed.contains("workpot-git-catchup"), "{listed}");

    fs::write(&release, "").expect("release");
    wait_until_git_has_ended(&repo);
    fs::remove_file(repo.work.join(".git/hooks/pre-merge-commit")).expect("hook");
    let (code, stdout, stderr) = run(catchup(&repo).arg("--all"));

    assert_eq!(code, 0, "{stdout}{stderr}");
    let listed = repo.git(&["worktree", "list"]);
    assert!(!listed.contains("workpot-git-catchup"), "{listed}");
}

/// Until nothing holds a busy file of a temporary worktree.
fn wait_until_git_has_ended(repo: &Fixture) {
    let root = repo.work.join(".git/workpot-git-catchup-worktrees");
    let deadline = Instant::now() + Duration::from_secs(30);
    let held = || {
        let runs = fs::read_dir(&root).expect("runs").filter_map(Result::ok);
        runs.filter_map(|run| fs::read_dir(run.path()).ok())
            .flat_map(|files| files.filter_map(Result::ok))
            .filter(|file| file.path().extension().is_some_and(|end| end == "busy"))
            .any(|file| fs::File::open(file.path()).is_ok_and(|file| file.try_lock().is_err()))
    };
    while held() {
        assert!(Instant::now() < deadline, "git did not end");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn all_says_in_json_which_temporary_worktree_it_kept() {
    let repo = stacked();
    hook(&repo, "post-merge", "git checkout -q --detach");

    let (code, stdout, stderr) = run(catchup(&repo).args(["--all", "--json"]));

    assert_eq!(code, 1, "{stdout}{stderr}");
    let said = report(&stdout);
    let kept = said["branches"][0]["kept"].as_str().expect("kept");
    assert!(kept.contains("workpot-git-catchup-worktrees"), "{kept}");
    assert!(stderr.contains("is kept"), "{stderr}");
    assert_eq!(said["branches"][1]["kept"], json!(null));
}

#[test]
fn all_without_a_fetch_uses_what_was_fetched_before() {
    let repo = stacked();
    let tips = repo.git(&["for-each-ref", "refs/heads", "refs/remotes"]);

    let (code, stdout, stderr) = run(catchup(&repo).args(["--all", "--no-fetch"]));

    assert_eq!(code, 0, "{stdout}{stderr}");
    assert!(stdout.starts_with("up to date: one, two\n"), "{stdout}");
    assert_eq!(
        repo.git(&["for-each-ref", "refs/heads", "refs/remotes"]),
        tips
    );
}

#[test]
fn a_signal_while_git_makes_the_temporary_worktree_removes_it() {
    let repo = stacked();
    let tips = repo.git(&["for-each-ref", "refs/heads"]);
    hook(
        &repo,
        "post-checkout",
        // The hook outlives the signal, so that macOS goes on to deliver it to the others.
        "trap : INT; kill -INT -$(ps -o pgid= -p $PPID | tr -d ' '); sleep 1",
    );

    let (_master, terminal) = pseudo_terminal();

    let output = in_a_group(&repo)
        .arg("--all")
        .stdin(terminal)
        .output()
        .expect("run");

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.signal(), Some(libc::SIGINT), "{stdout}");
    assert!(
        stdout.contains("skipped one: the run was stopped"),
        "{stdout}"
    );
    assert_eq!(repo.git(&["for-each-ref", "refs/heads"]), tips);
    let listed = repo.git(&["worktree", "list"]);
    assert!(!listed.contains("workpot-git-catchup"), "{listed}");
}

/// `git reset --hard` in the current worktree would reset another branch.
#[test]
fn all_prints_a_reset_that_acts_on_the_branch_it_is_said_of() {
    let repo = stacked();
    repo.git(&["switch", "-q", "one"]);
    repo.commit("removed");
    repo.git(&["push", "-q"]);
    repo.git(&["switch", "-q", "main"]);
    let other = repo.dir.path().join("other");
    repo.git_in(&other, &["fetch", "-q"]);
    repo.git_in(&other, &["switch", "-q", "one"]);
    repo.git_in(&other, &["reset", "-q", "--hard", "HEAD^"]);
    repo.git_in(&other, &["push", "-q", "--force", "origin", "one"]);

    let (_, stdout, stderr) = run(catchup(&repo).args(["--all", "--dry-run"]));
    assert!(
        stdout.contains("`git switch 'one' && git reset --hard 'origin/one'`"),
        "{stdout}{stderr}"
    );

    let folder = repo.dir.path().join("wt");
    repo.git(&[
        "worktree",
        "add",
        "-q",
        folder.to_str().expect("UTF-8"),
        "one",
    ]);
    let folder = fs::canonicalize(&folder).expect("path");
    let (_, stdout, stderr) = run(catchup(&repo).arg("--all"));
    let command = format!("`git -C '{}' reset --hard 'origin/one'`", folder.display());
    assert!(stdout.contains(&command), "{stdout}{stderr}");
}

/// `parent` had a commit removed from its upstream, which `child` would publish.
#[test]
fn a_push_that_would_publish_what_a_base_had_removed_is_said_and_exits_with_1() {
    let repo = Fixture::new();
    for (name, from) in [("parent", "main"), ("child", "parent")] {
        repo.git(&["switch", "-q", "-c", name, from]);
        repo.commit(name);
        repo.git(&["push", "-q", "-u", "origin", name]);
    }
    repo.git(&["switch", "-q", "parent"]);
    repo.commit("removed");
    repo.git(&["push", "-q", "origin", "parent"]);
    let root = repo.dir.path();
    let other = root.join("other");
    repo.git_in(root, &["clone", "-q", "remote.git", "other"]);
    repo.git_in(&other, &["switch", "-q", "parent"]);
    repo.git_in(&other, &["reset", "-q", "--hard", "HEAD~1"]);
    repo.git_in(&other, &["push", "-q", "--force", "origin", "parent"]);
    repo.git(&["switch", "-q", "child"]);

    let (code, stdout, stderr) = run(catchup(&repo).arg("--push"));

    assert_eq!(code, 1, "{stdout}{stderr}");
    let why = "not pushed: commits that were removed from origin/parent, the upstream of parent, would be published with this branch; look, take them out of both, or push by hand";
    assert_eq!(stdout, format!("child\n  merged parent\n  {why}\n"));

    let (code, stdout, stderr) = run(catchup(&repo).args(["--push", "--json"]));

    assert_eq!(code, 1, "{stdout}{stderr}");
    let said = report(&stdout);
    assert_eq!(said["push"]["status"], "not-pushed");
    assert_eq!(said["push"]["reason"], why);
    assert_eq!(said["push"]["base"], "parent");

    let (code, stdout, stderr) = run(catchup(&repo).args(["--all", "--push", "--json"]));

    assert_eq!(code, 1, "{stdout}{stderr}");
    let log = repo.git_in(&repo.remote, &["log", "--format=%s", "child"]);
    assert!(!log.contains("removed"), "{log}");
}

/// A merge that was killed with its run leaves a change. The user adds one, and the next run keeps
/// all of it, with the command that removes it.
#[test]
fn a_killed_worktree_with_changes_is_kept_and_the_command_that_is_printed_removes_it() {
    let repo = stacked();
    hook(
        &repo,
        "pre-merge-commit",
        "git_pid=$(ps -o ppid= -p $PPID); kill -KILL $git_pid $PPID; kill -KILL $$",
    );
    let killed = in_a_group(&repo)
        .arg("--all")
        .stdin(Stdio::null())
        .output()
        .expect("run");
    assert_eq!(killed.status.signal(), Some(libc::SIGKILL));
    wait_until_git_has_ended(&repo);
    fs::remove_file(repo.work.join(".git/hooks/pre-merge-commit")).expect("hook");
    let listed = repo.git(&["worktree", "list", "--porcelain"]);
    let left = listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .find(|folder| folder.contains("workpot-git-catchup"))
        .expect("left");
    fs::write(Path::new(left).join("mine"), "of the user").expect("write");

    let (code, stdout, stderr) = run(catchup(&repo).arg("--all"));

    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stdout.contains("skipped one: another worktree"), "{stdout}");
    assert_eq!(
        fs::read_to_string(Path::new(left).join("mine")).expect("kept"),
        "of the user"
    );
    let command = format!("git worktree remove --force --force '{left}'");
    assert!(
        stderr.contains(&format!("remove it with `{command}`")),
        "{stderr}"
    );
    repo.git(&["worktree", "remove", "--force", "--force", left]);
    let (code, stdout, stderr) = run(catchup(&repo).arg("--all"));
    assert_eq!(code, 0, "{stdout}{stderr}");
}

const ADVICE: &str =
    "skipped feat: there are changes that are not committed; commit or stash them first:\n";

#[test]
fn changed_files_are_named_under_their_folders() {
    let repo = behind();
    let deep = "acme/src/main/java/com/acme/logging";
    fs::create_dir_all(repo.work.join(deep)).expect("folders");
    for file in ["acme/pom.xml", &format!("{deep}/Filter.java")] {
        repo.commit(file);
        fs::write(repo.work.join(file), "changed").expect("write");
    }

    let (_, stdout, stderr) = run(catchup(&repo).arg("--dry-run"));

    let listed = "  acme/\n    pom.xml\n  acme/src/…/logging/\n    Filter.java\n";
    assert_eq!(stdout, format!("{ADVICE}{listed}"), "{stderr}");
}

/// `feat` with eleven changed files: two added, one removed, seven of one line changed and one
/// binary file.
fn many_changes() -> Fixture {
    let repo = behind();
    let changed: Vec<String> = (0..7).map(|n| format!("changed{n}")).collect();
    for file in changed.iter().map(String::as_str).chain(["gone", "image"]) {
        repo.commit(file);
    }
    for file in &changed {
        fs::write(repo.work.join(file), "one\ntwo\n").expect("write");
    }
    fs::write(repo.work.join("image"), [0, 1, 2]).expect("write");
    for file in [":new", "newer"] {
        fs::write(repo.work.join(file), "a\nb\nc\n").expect("write");
        repo.git(&["--literal-pathspecs", "add", "--", file]);
    }
    repo.git(&["rm", "-q", "gone"]);
    repo
}

const PLAIN_TOTALS: &str = "  11 files: 2 added, 1 removed, 8 changed; +20 -8 lines\n";

#[test]
fn many_changed_files_are_counted_as_git_counts_them() {
    let repo = many_changes();

    let (_, stdout, stderr) = run(catchup(&repo).arg("--dry-run").env_remove("NO_COLOR"));

    assert_eq!(stdout, format!("{ADVICE}{PLAIN_TOTALS}"), "{stderr}");
}

#[test]
fn the_totals_are_coloured_only_when_git_would_and_never_in_json() {
    let repo = many_changes();
    repo.git(&["config", "color.ui", "always"]);
    let dry_run = || {
        let mut command = catchup(&repo);
        command.arg("--dry-run").env_remove("NO_COLOR");
        command
    };

    let (_, coloured, _) = run(&mut dry_run());
    assert!(coloured.contains("\x1b[32m2 added\x1b[m"), "{coloured:?}");
    assert!(coloured.contains("\x1b[31m-8\x1b[m"), "{coloured:?}");

    let (_, plain, _) = run(dry_run().env("NO_COLOR", "1"));
    assert_eq!(plain, format!("{ADVICE}{PLAIN_TOTALS}"));

    let (_, json, _) = run(dry_run().arg("--json"));
    let message = report(&json)["skipped"]["message"].clone();
    assert!(
        message
            .as_str()
            .is_some_and(|m| m.ends_with(PLAIN_TOTALS.trim_end())),
        "{message}"
    );
}
