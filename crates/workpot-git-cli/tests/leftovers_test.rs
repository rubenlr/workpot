//! `git leftovers` as git and a shell run it.

#[path = "../../workpot-git/tests/common/mod.rs"]
mod common;

use assert_cmd::Command;
use common::{Fixture, REPO_ENV, environment};
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};

fn leftovers(repo: &Fixture, folder: &Path) -> Command {
    let mut command = Command::cargo_bin("git-leftovers").expect("binary");
    for name in REPO_ENV {
        command.env_remove(name);
    }
    command.envs(environment(repo.dir.path()));
    command.current_dir(folder);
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

fn with_one_branch() -> Fixture {
    let repo = Fixture::new();
    repo.branch_with_commit("feat");
    repo
}

#[test]
fn lists_each_branch_with_its_label() {
    let repo = with_one_branch();
    repo.branch_with_commit("reset");
    let dropped = repo.git(&["rev-parse", "reset"]);
    repo.git(&["branch", "-f", "reset", "main"]);

    let (code, stdout, stderr) = run(&mut leftovers(&repo, &repo.work));

    assert_eq!(code, 0, "{stderr}");
    let short = &dropped[..12];
    assert_eq!(
        stdout,
        format!("local     feat\nnew       reset  (took off {short})\n")
    );
}

#[test]
fn json_has_every_key() {
    let repo = with_one_branch();
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    let commit = repo.git(&["rev-parse", "feat"]);

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).arg("--json"));

    assert_eq!(code, 0, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(
        report,
        serde_json::json!({
            "schema": 1,
            "branches": [{
                "name": "feat",
                "label": "tracked",
                "commit": commit,
                "upstream": "origin/feat",
                "dropped": null,
            }],
            "skipped": [],
            "unfetched": [],
            "unchecked": [],
            "deleted": [],
            "kept": [],
        })
    );
}

#[test]
fn json_names_the_commit_that_a_branch_was_taken_off() {
    let repo = with_one_branch();
    let dropped = repo.git(&["rev-parse", "feat"]);
    repo.git(&["branch", "-f", "feat", "main"]);

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).arg("--json"));

    assert_eq!(code, 0, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["branches"][0]["label"], "new");
    assert_eq!(report["branches"][0]["dropped"], dropped.as_str());
}

#[test]
fn no_fetch_keeps_the_last_known_remote_branches() {
    let repo = with_one_branch();
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    repo.delete_on_remote("feat");

    let (code, stdout, _) = run(leftovers(&repo, &repo.work).arg("--no-fetch"));
    assert_eq!((code, stdout.as_str()), (0, "tracked   feat\n"));

    let (code, stdout, _) = run(&mut leftovers(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "gone      feat\n"));
}

#[test]
fn repo_can_be_named_from_another_folder() {
    let repo = with_one_branch();
    let outside = repo.dir.path();

    let (code, stdout, stderr) = run(leftovers(&repo, outside).args(["-C", "work"]));

    assert_eq!((code, stdout.as_str()), (0, "local     feat\n"), "{stderr}");
}

/// Git passes `--git-dir` on in `GIT_DIR`. The fetch must not lose it either.
#[test]
fn works_as_a_git_command_with_a_git_dir() {
    let repo = with_one_branch();
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    repo.delete_on_remote("feat");
    let binary = assert_cmd::cargo::cargo_bin("git-leftovers");
    let path = format!(
        "{}:{}",
        binary.parent().expect("folder").display(),
        std::env::var("PATH").expect("PATH")
    );
    let mut git = std::process::Command::new("git");
    common::isolate(&mut git, repo.dir.path());

    let output = git
        .env("PATH", path)
        .current_dir(repo.dir.path())
        .args(["--git-dir=work/.git", "leftovers"])
        .output()
        .expect("git");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "gone      feat\n");
}

#[test]
fn remote_that_cannot_be_reached_is_warned_about() {
    let repo = with_one_branch();
    repo.git(&["remote", "set-url", "origin", "../nowhere.git"]);

    let (code, stdout, stderr) = run(&mut leftovers(&repo, &repo.work));

    assert_eq!((code, stdout.as_str()), (1, "local     feat\n"));
    assert!(stderr.contains("cannot fetch origin"), "{stderr}");
}

#[test]
fn shallow_clone_and_repo_without_a_remote_stop_with_the_fix() {
    let repo = Fixture::new();
    repo.commit("more");
    repo.git(&["push", "-q", "origin", "main"]);
    let url = format!("file://{}", repo.remote.display());
    let root = repo.dir.path();
    repo.git_in(root, &["clone", "-q", "--depth", "1", &url, "shallow"]);
    repo.git_in(root, &["init", "-q", "alone"]);

    for (folder, fix) in [
        ("shallow", "git fetch --unshallow"),
        ("alone", "git remote add"),
    ] {
        let (code, stdout, stderr) = run(leftovers(&repo, &root.join(folder)).arg("--json"));
        assert_eq!((code, stdout.as_str()), (1, ""), "{folder}");
        assert!(stderr.contains(fix), "{stderr}");
    }
}

/// An executable shell script.
fn script(path: PathBuf, body: &str) -> PathBuf {
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    path
}

#[test]
fn each_c_starts_from_the_one_before_also_with_a_relative_git_dir() {
    let repo = with_one_branch();
    std::fs::create_dir_all(repo.work.join("sub")).expect("folder");
    let outside = repo.dir.path();

    let (code, stdout, stderr) =
        run(leftovers(&repo, outside).args(["-C", "work", "-C", "sub", "--no-fetch"]));
    assert_eq!((code, stdout.as_str()), (0, "local     feat\n"), "{stderr}");

    let (code, stdout, stderr) = run(leftovers(&repo, outside)
        .env("GIT_DIR", ".git")
        .args(["-C", "work"]));
    assert_eq!((code, stdout.as_str()), (0, "local     feat\n"), "{stderr}");
}

#[test]
fn skipped_branch_and_names_that_are_not_utf8_are_told() {
    let repo = with_one_branch();
    let tip = repo.git(&["rev-parse", "feat"]);
    // Some file systems refuse such a name as a file, so the refs are written packed.
    repo.git(&["pack-refs", "--all"]);
    let packed = repo.work.join(".git/packed-refs");
    // Without its header, which says that the file is sorted, git sorts it itself.
    let mut refs: Vec<u8> = std::fs::read_to_string(&packed)
        .expect("packed-refs")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| format!("{line}\n").into_bytes())
        .collect();
    for name in ["refs/heads/bad-", "refs/remotes/origin/\u{202e}bad-"] {
        refs.write_all(format!("{tip} {name}").as_bytes())
            .expect("write");
        refs.write_all(b"\xff\n").expect("write");
    }
    std::fs::write(&packed, refs).expect("packed-refs");

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work)
        .env("RUST_LOG", "warn")
        .arg("--no-fetch"));
    assert_eq!((code, stdout.as_str()), (1, "local     feat\n"), "{stderr}");
    assert!(stderr.contains("skipped bad-\u{fffd}"), "{stderr}");
    assert!(stderr.contains("cannot read the remote branch"), "{stderr}");
    assert!(!stderr.contains('\u{202e}'), "{stderr:?}");

    let (code, stdout, _) = run(leftovers(&repo, &repo.work).args(["--no-fetch", "--json"]));
    assert_eq!(code, 1);
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["skipped"][0]["name"], "bad-\u{fffd}");
    assert_eq!(report["branches"][0]["name"], "feat");
}

#[test]
fn old_git_stops_and_names_the_version() {
    let repo = with_one_branch();
    let bin = repo.dir.path().join("bin");
    std::fs::create_dir(&bin).expect("folder");
    script(bin.join("git"), "echo git version 2.16.0");

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).env("PATH", &bin));

    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(stderr.contains("2.39 or newer"), "{stderr}");
}

/// Git and `ssh` may ask only where somebody can answer. `ssh` is a script here, which notes
/// whether it was given what a passphrase prompt needs.
#[test]
fn only_a_user_at_a_terminal_is_asked() {
    let repo = with_one_branch();
    repo.git(&["remote", "set-url", "origin", "ssh://git.example.com/a.git"]);
    let noted = repo.dir.path().join("noted");
    let ssh = script(
        repo.dir.path().join("ssh"),
        &format!(
            "echo \"${{GPG_TTY-nothing}}\" > '{}'; exit 1",
            noted.display()
        ),
    );
    let mut git_leftovers = leftovers(&repo, &repo.work);
    git_leftovers
        .env("GIT_SSH_COMMAND", &ssh)
        .env("GPG_TTY", "the-terminal");

    let (code, _, _) = run(&mut git_leftovers);
    assert_eq!(code, 1);
    assert_eq!(std::fs::read_to_string(&noted).expect("noted"), "nothing\n");

    let (_master, terminal) = pseudo_terminal();
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("git-leftovers"));
    common::isolate(&mut command, repo.dir.path());
    let status = command
        .current_dir(&repo.work)
        .env("GIT_SSH_COMMAND", &ssh)
        .env("GPG_TTY", "the-terminal")
        .stdin(terminal)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("run");

    assert_eq!(status.code(), Some(1));
    assert_eq!(
        std::fs::read_to_string(&noted).expect("noted"),
        "the-terminal\n"
    );
}

#[test]
fn folder_without_a_repository_stops_with_what_git_says() {
    let repo = Fixture::new();

    let (code, stdout, stderr) =
        run(leftovers(&repo, repo.dir.path()).env("GIT_CEILING_DIRECTORIES", repo.dir.path()));

    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(stderr.contains("not a git repository"), "{stderr}");
}

#[test]
fn bare_repository_inside_a_clone_is_refused_when_the_user_says_so() {
    let repo = Fixture::new();
    repo.git(&["init", "-q", "--bare", "vendor.git"]);
    let embedded = repo.work.join("vendor.git");
    let global = repo.dir.path().join("gitconfig");
    std::fs::write(&global, "[safe]\n\tbareRepository = explicit\n").expect("config");

    let (code, stdout, stderr) = run(leftovers(&repo, &embedded).env("GIT_CONFIG_GLOBAL", &global));

    assert_eq!((code, stdout.as_str()), (1, ""), "{stderr}");
    assert!(stderr.contains("safe.bareRepository"), "{stderr}");
}

#[test]
fn wrong_usage_exits_with_2() {
    let repo = Fixture::new();

    let (code, _, _) = run(leftovers(&repo, &repo.work).arg("--nope"));
    assert_eq!(code, 2);
    let (code, stdout, _) = run(leftovers(&repo, &repo.work).arg("-h"));
    assert_eq!(code, 0);
    assert!(stdout.contains("git leftovers"), "{stdout}");
}

fn commit_file(repo: &Fixture, file: &str, content: &str) {
    std::fs::write(repo.work.join(file), content).expect("write");
    repo.git(&["add", "--", file]);
    repo.git(&["commit", "-q", "-m", file]);
}

/// `lower` and `upper` on top of it, squashed into `main`, which then changed what `lower` had.
fn with_a_squashed_stack() -> Fixture {
    let repo = Fixture::new();
    commit_file(&repo, "f", "one\n");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", "-c", "lower"]);
    commit_file(&repo, "f", "two\n");
    repo.git(&["switch", "-q", "-c", "upper"]);
    commit_file(&repo, "g", "g");
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["merge", "-q", "--squash", "upper"]);
    repo.git(&["commit", "-q", "-m", "squashed"]);
    commit_file(&repo, "f", "three\n");
    repo.git(&["push", "-q", "origin", "main"]);
    repo
}

#[test]
fn squashed_and_stacked_branches_are_shown() {
    let repo = with_a_squashed_stack();

    let (code, stdout, stderr) = run(&mut leftovers(&repo, &repo.work));
    assert_eq!(
        (code, stdout.as_str()),
        (0, "stacked   lower\nsquashed  upper\n"),
        "{stderr}"
    );

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).arg("--json"));
    assert_eq!(code, 0, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["branches"][0]["label"], "stacked");
    assert_eq!(report["branches"][1]["label"], "squashed");
    assert_eq!(report["unchecked"], serde_json::json!([]));
}

#[test]
fn branch_that_cannot_be_checked_is_listed_and_told() {
    let repo = with_one_branch();
    commit_file(&repo, "other", "other");
    repo.git(&["push", "-q", "origin", "main"]);
    let blob = repo.git(&["rev-parse", "feat:feat"]);
    let (folder, file) = blob.split_at(2);
    std::fs::remove_file(repo.work.join(".git/objects").join(folder).join(file)).expect("remove");

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).arg("--no-fetch"));
    assert_eq!((code, stdout.as_str()), (1, "local     feat\n"), "{stderr}");
    assert!(
        stderr.contains("cannot tell whether this landed: feat: "),
        "{stderr}"
    );

    let (code, stdout, _) = run(leftovers(&repo, &repo.work).args(["--no-fetch", "--json"]));
    assert_eq!(code, 1);
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["branches"][0]["label"], "local");
    assert_eq!(report["unchecked"][0]["name"], "feat");
    assert!(
        !report["unchecked"][0]["reason"]
            .as_str()
            .expect("text")
            .is_empty()
    );
}

/// `feat` removed a line that `main` changed. A merge that keeps the side of `main`, by a driver,
/// or both sides, by `union`, would change nothing there, and the work would look landed.
fn with_a_conflict_that_a_driver_would_hide() -> Fixture {
    let repo = Fixture::new();
    commit_file(&repo, "f", "1\n2\n3\n");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", "-c", "feat"]);
    commit_file(&repo, "f", "1\n3\n");
    repo.git(&["switch", "-q", "main"]);
    commit_file(&repo, "f", "1\ntwo\n3\n");
    repo.git(&["push", "-q", "origin", "main"]);
    repo
}

/// The user has a config that would hide the conflict, and git in the repository obeys it.
#[test]
fn config_of_the_user_and_the_environment_do_not_reach_the_checks() {
    let repo = with_a_conflict_that_a_driver_would_hide();
    let attributes = repo.dir.path().join("attributes");
    std::fs::write(&attributes, "f merge=ours\n").expect("write");
    let path = attributes.display().to_string();
    let config = format!("[core]\nattributesFile = {path}\n[merge \"ours\"]\ndriver = true\n");
    std::fs::write(repo.dir.path().join(".gitconfig"), config).expect("write");
    let parameters = format!("'core.attributesFile'='{path}' 'merge.ours.driver'='true'");
    let count = [
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.attributesFile"),
        ("GIT_CONFIG_VALUE_0", path.as_str()),
        ("GIT_CONFIG_KEY_1", "merge.ours.driver"),
        ("GIT_CONFIG_VALUE_1", "true"),
    ];
    // A tree whose attributes make a merge keep both sides.
    repo.git(&["switch", "-q", "--orphan", "attrs"]);
    commit_file(&repo, ".gitattributes", "f merge=union\n");
    let source = repo.git(&["rev-parse", "attrs^{tree}"]);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["branch", "-q", "-D", "attrs"]);
    let merged = |vars: &[(&str, &str)]| {
        let mut git = std::process::Command::new("git");
        common::isolate(&mut git, repo.dir.path());
        git.env_remove("GIT_CONFIG_GLOBAL")
            .envs(vars.iter().copied());
        let output = git
            .arg("-C")
            .arg(&repo.work)
            .args(["merge-tree", "--write-tree", "main", "feat"])
            .output()
            .expect("git");
        output.status.success()
    };
    assert!(merged(&[]), "the config of the user is not in effect");
    // The attributes that git reads without being told: `union` needs no driver.
    for folder in ["git", ".config/git"] {
        let folder = repo.dir.path().join(folder);
        std::fs::create_dir_all(&folder).expect("folder");
        std::fs::write(folder.join("attributes"), "f merge=union\n").expect("write");
    }
    assert!(merged(&[("GIT_ATTR_SOURCE", &source)]), "nor the source");

    let cases: [&[(&str, &str)]; 4] = [
        &[],
        &[("GIT_CONFIG_PARAMETERS", &parameters)],
        &count,
        &[
            ("GIT_ATTR_SOURCE", &source),
            ("GIT_EXTERNAL_DIFF", "false"),
            ("GIT_DIFF_OPTS", "--unified=0"),
        ],
    ];
    for vars in cases {
        let mut command = leftovers(&repo, &repo.work);
        command
            .env_remove("GIT_CONFIG_GLOBAL")
            .envs(vars.iter().copied())
            .arg("--no-fetch");
        let (code, stdout, stderr) = run(&mut command);
        assert_eq!(
            (code, stdout.as_str()),
            (0, "local     feat\n"),
            "{vars:?} {stderr}"
        );
    }
}

#[test]
fn without_a_temporary_folder_no_branch_can_be_checked() {
    let repo = with_one_branch();

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work)
        .env("TMPDIR", repo.dir.path().join("nowhere"))
        .arg("--no-fetch"));

    assert_eq!((code, stdout.as_str()), (1, "local     feat\n"), "{stderr}");
    assert!(
        stderr.contains("cannot tell whether this landed: feat: "),
        "{stderr}"
    );
}

/// The two ends of a terminal.
fn pseudo_terminal() -> (std::fs::File, std::fs::File) {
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

/// Run `--delete --no-fetch` at a terminal and type `answers`. Exit code, stdout, and what the
/// terminal showed.
fn answering(repo: &Fixture, answers: &str) -> (i32, String, String) {
    at_terminal(repo, &["--delete", "--no-fetch"], answers)
}

/// As [`answering`], with the arguments given.
fn at_terminal(repo: &Fixture, arguments: &[&str], typed: &str) -> (i32, String, String) {
    let (mut master, terminal) = pseudo_terminal();
    // The terminal keeps what is typed until it is read. Ends of the input come last, one for each
    // question too many, so that the run ends and does not wait for ever.
    master.write_all(typed.as_bytes()).expect("type");
    master.write_all(&[4; 8]).expect("type");
    let mut screen = master.try_clone().expect("clone");
    let shown = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        // Ends with an error when the last terminal end is closed.
        let _ignored = std::io::Read::read_to_end(&mut screen, &mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let output = {
        let mut command = binary(repo);
        command
            .args(arguments)
            .stdin(terminal.try_clone().expect("clone"))
            .stderr(terminal)
            .stdout(std::process::Stdio::piped())
            .output()
            .expect("run")
    };
    (
        output.status.code().expect("code"),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        shown.join().expect("screen"),
    )
}

/// The command in the work tree, for tests that wire its streams themselves.
fn binary(repo: &Fixture) -> std::process::Command {
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("git-leftovers"));
    common::isolate(&mut command, repo.dir.path());
    command.current_dir(&repo.work);
    command
}

/// `a`, `b` and `c` landed; `open` did not.
fn with_three_finished_branches() -> Fixture {
    let repo = Fixture::new();
    for name in ["a", "b", "c"] {
        repo.branch_with_commit(name);
        repo.land(name);
    }
    repo.branch_with_commit("open");
    repo
}

fn branches(repo: &Fixture) -> String {
    repo.git(&["for-each-ref", "--format=%(refname:short)", "refs/heads/"])
        .replace('\n', " ")
}

#[test]
fn each_answer_is_obeyed() {
    for (answers, left) in [
        ("y\nn\ny\n", "b main open"),
        ("n\nno\n\n", "a b c main open"),
        ("what\nyes\nq\n", "b c main open"),
        ("n\nall\n", "a main open"),
        ("quit\n", "a b c main open"),
        // Ctrl-D: the end of the input.
        ("y\n\u{4}", "b c main open"),
    ] {
        let repo = with_three_finished_branches();

        let (code, stdout, screen) = answering(&repo, answers);

        assert_eq!(code, 0, "{answers:?} {screen}");
        assert_eq!(branches(&repo), left, "{answers:?} {screen}");
        assert!(screen.contains("delete a (merged)?"), "{screen}");
        assert!(!stdout.contains('?'), "{stdout}");
    }
}

#[test]
fn yes_deletes_every_finished_branch_and_prints_how_to_restore_it() {
    let repo = with_three_finished_branches();
    let tip = repo.git(&["rev-parse", "a"]);

    let (code, stdout, stderr) =
        run(leftovers(&repo, &repo.work).args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(branches(&repo), "main open");
    assert!(stderr.contains("warning: not fetched"), "{stderr}");
    assert!(
        stdout.contains(&format!("deleted a (was {tip})")),
        "{stdout}"
    );
    let restore = stdout
        .lines()
        .find_map(|line| line.strip_prefix("  restore: "))
        .expect("restore");
    let mut shell = std::process::Command::new("sh");
    common::isolate(&mut shell, repo.dir.path());
    assert!(shell.args(["-c", restore]).status().expect("sh").success());
    assert_eq!(repo.git(&["rev-parse", "a"]), tip);
}

#[test]
fn without_a_terminal_it_only_lists() {
    let repo = with_three_finished_branches();

    for arguments in [
        ["--delete", "--no-fetch"].as_slice(),
        &["--delete", "--json"],
    ] {
        let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).args(arguments));

        assert_eq!(code, 1, "{stderr}");
        assert!(stderr.contains("nothing deleted"), "{stderr}");
        assert!(stdout.contains("merged"), "{stdout}");
        assert_eq!(branches(&repo), "a b c main open");
    }
}

#[test]
fn json_tells_what_was_deleted_and_what_was_kept() {
    let repo = with_three_finished_branches();
    repo.git(&["switch", "-q", "c"]);

    let (code, stdout, stderr) =
        run(leftovers(&repo, &repo.work).args(["--delete", "-y", "--json"]));

    assert_eq!(code, 1, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["deleted"][0]["name"], "a");
    assert_eq!(report["deleted"][1]["name"], "b");
    assert_eq!(report["kept"][0]["name"], "c");
    assert!(stderr.contains("switch to another branch"), "{stderr}");
    assert_eq!(branches(&repo), "c main open");
}

/// `git` that moves `a` between the last look of the command and the delete.
#[test]
fn branch_that_moves_while_it_is_deleted_is_put_back() {
    let repo = with_three_finished_branches();
    repo.git(&["push", "-q", "-u", "origin", "a"]);
    let elsewhere = repo.git(&["rev-parse", "open"]);
    let found = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .expect("sh");
    let git = String::from_utf8_lossy(&found.stdout).trim().to_string();
    let bin = repo.dir.path().join("bin");
    std::fs::create_dir(&bin).expect("folder");
    let work = repo.work.display();
    script(
        bin.join("git"),
        &format!(
            "case \"$*\" in *\"branch -D -- a\"*) '{git}' -C '{work}' update-ref refs/heads/a {elsewhere};; esac\nexec '{git}' \"$@\""
        ),
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").expect("PATH"));

    let (code, stdout, stderr) =
        run(leftovers(&repo, &repo.work)
            .env("PATH", path)
            .args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(
        stderr.contains(&format!("kept a: it moved to {elsewhere}")),
        "{stderr}"
    );
    assert_eq!(repo.git(&["rev-parse", "a"]), elsewhere);
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "a@{upstream}"]),
        "origin/a"
    );
}

#[test]
fn yes_without_delete_is_wrong_usage() {
    let repo = Fixture::new();

    let (code, _, _) = run(leftovers(&repo, &repo.work).arg("-y"));

    assert_eq!(code, 2);
}

/// The path of the real `git`.
fn real_git() -> String {
    let found = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .expect("sh");
    String::from_utf8_lossy(&found.stdout).trim().to_string()
}

/// A `PATH` with a `git` that runs `before` and then the real one. `$git` is the real one, and
/// `$work` the work tree.
fn path_with_git(repo: &Fixture, before: &str) -> String {
    let bin = repo.dir.path().join("bin");
    std::fs::create_dir_all(&bin).expect("folder");
    let git = real_git();
    let work = repo.work.display();
    script(
        bin.join("git"),
        &format!("git='{git}'\nwork='{work}'\n{before}\nexec \"$git\" \"$@\""),
    );
    format!("{}:{}", bin.display(), std::env::var("PATH").expect("PATH"))
}

fn paste(repo: &Fixture, command: &str) {
    let mut shell = std::process::Command::new("/bin/sh");
    common::isolate(&mut shell, repo.dir.path());
    let status = shell
        .args(["-c", command])
        .current_dir(repo.dir.path())
        .status()
        .expect("sh");
    assert!(status.success(), "{command}");
}

/// The restore commands in what was said.
fn restores(said: &str) -> Vec<&str> {
    said.lines()
        .filter_map(|line| line.trim_end().strip_prefix("  restore: "))
        .collect()
}

#[test]
fn delete_never_removes_a_branch_that_is_not_finished() {
    let repo = with_three_finished_branches();
    for name in ["gone", "tracked"] {
        repo.branch_with_commit(name);
        repo.git(&["push", "-q", "-u", "origin", name]);
    }
    repo.delete_on_remote("gone");
    repo.git(&["branch", "new"]);

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work).args(["--delete", "-y"]));

    assert_eq!(code, 0, "{stderr}");
    assert!(stdout.contains("gone      gone"), "{stdout}");
    assert!(stdout.contains("local     open"), "{stdout}");
    assert!(stdout.contains("new       new"), "{stdout}");
    assert!(stdout.contains("tracked   tracked"), "{stdout}");
    assert_eq!(branches(&repo), "gone main new open tracked");
}

#[test]
fn nothing_is_deleted_on_a_remote() {
    let repo = with_three_finished_branches();
    repo.git(&["push", "-q", "-u", "origin", "a", "b"]);
    let remote_refs = || repo.git_in(&repo.remote, &["for-each-ref"]);
    let before = remote_refs();

    let (code, _, stderr) = run(leftovers(&repo, &repo.work).args(["--delete", "-y"]));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(branches(&repo), "main open");
    assert_eq!(remote_refs(), before);
    let tracked = repo.git(&[
        "for-each-ref",
        "refs/remotes/origin/a",
        "refs/remotes/origin/b",
    ]);
    assert_eq!(tracked.lines().count(), 2);
}

#[test]
fn a_short_answer_in_capitals_counts_and_an_unknown_one_asks_again() {
    let repo = with_three_finished_branches();

    let (code, _, screen) = answering(&repo, "maybe\nY\nA\n");

    assert_eq!(code, 0, "{screen}");
    assert_eq!(screen.matches("delete a (merged)?").count(), 2, "{screen}");
    assert_eq!(screen.matches("delete b (merged)?").count(), 1, "{screen}");
    assert!(!screen.contains("delete c"), "{screen}");
    assert_eq!(branches(&repo), "main open");
}

#[test]
fn a_branch_that_is_kept_is_not_asked_about() {
    let repo = with_three_finished_branches();
    repo.git(&["switch", "-q", "a"]);

    let (code, _, screen) = answering(&repo, "n\nn\n");

    assert_eq!(code, 1, "{screen}");
    assert!(screen.contains("kept a: it is checked out in"), "{screen}");
    assert!(!screen.contains("delete a"), "{screen}");
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn at_a_terminal_json_asks_nothing_and_deletes_nothing() {
    let repo = with_three_finished_branches();

    let (code, stdout, screen) = at_terminal(&repo, &["--delete", "--json", "--no-fetch"], "y\n");

    assert_eq!(code, 1, "{screen}");
    assert!(screen.contains("nothing deleted"), "{screen}");
    assert!(!screen.contains("delete a"), "{screen}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    assert_eq!(report["deleted"], serde_json::json!([]));
    assert_eq!(report["kept"], serde_json::json!([]));
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn without_a_terminal_to_answer_on_nothing_is_asked() {
    let repo = with_three_finished_branches();
    let (mut master, terminal) = pseudo_terminal();
    let mut screen = master.try_clone().expect("clone");
    let shown = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ignored = std::io::Read::read_to_end(&mut screen, &mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    master.write_all(b"all\n").expect("type");

    let status = binary(&repo)
        .args(["--delete", "--no-fetch"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(terminal)
        .status()
        .expect("run");

    let screen = shown.join().expect("screen");
    assert_eq!(status.code(), Some(1), "{screen}");
    assert!(screen.contains("nothing deleted"), "{screen}");
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn without_a_terminal_for_the_questions_nothing_is_asked() {
    let repo = with_three_finished_branches();
    let (mut master, terminal) = pseudo_terminal();
    master.write_all(b"all\n").expect("type");

    let output = binary(&repo)
        .args(["--delete", "--no-fetch"])
        .stdin(terminal)
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("nothing deleted"), "{stderr}");
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn branch_that_moves_while_the_user_is_asked_is_kept() {
    let repo = with_three_finished_branches();
    let elsewhere = repo.git(&["rev-parse", "open"]);
    let (mut master, terminal) = pseudo_terminal();
    let mut child = binary(&repo)
        .args(["--delete", "--no-fetch"])
        .stdin(terminal.try_clone().expect("clone"))
        .stderr(terminal)
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("run");
    let mut screen = master.try_clone().expect("clone");
    let (sender, shown) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = [0; 1024];
        while let Ok(read @ 1..) = std::io::Read::read(&mut screen, &mut bytes) {
            if sender.send(bytes[..read].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut said = Vec::new();
    while !String::from_utf8_lossy(&said).contains("delete a (merged)?") {
        let more = shown.recv_timeout(std::time::Duration::from_secs(30));
        said.extend(more.expect("the question"));
    }

    repo.git(&["update-ref", "refs/heads/a", &elsewhere]);
    master.write_all(b"y\nq\n").expect("type");
    let status = child.wait().expect("wait");

    assert_eq!(status.code(), Some(1));
    assert_eq!(repo.git(&["rev-parse", "a"]), elsewhere);
}

#[test]
fn json_has_every_key_of_a_deleted_branch() {
    let repo = with_three_finished_branches();
    repo.git(&["push", "-q", "-u", "origin", "a"]);
    let tip = repo.git(&["rev-parse", "a"]);

    let (code, stdout, stderr) =
        run(leftovers(&repo, &repo.work).args(["--delete", "-y", "--json"]));

    assert_eq!(code, 0, "{stderr}");
    let report: Value = serde_json::from_str(&stdout).expect("json");
    let gone = &report["deleted"][0];
    assert_eq!(gone["name"], "a");
    assert_eq!(gone["commit"], tip.as_str());
    assert_eq!(gone["upstream"], "origin/a");
    assert_eq!(gone["note"], Value::Null);
    assert_eq!(report["kept"], serde_json::json!([]));
    paste(&repo, gone["restore"].as_str().expect("command"));
    assert_eq!(repo.git(&["rev-parse", "a"]), tip);
}

/// The second look: the branch moves after it was found fit to delete, before git is run.
#[test]
fn branch_that_moves_before_git_deletes_it_is_left_alone() {
    let repo = with_three_finished_branches();
    let elsewhere = repo.git(&["rev-parse", "open"]);
    let ran = repo.dir.path().join("ran");
    let path = path_with_git(
        &repo,
        &format!(
            "echo \"$*\" >> '{}'\ncase \"$*\" in *'config --local'*) \"$git\" -C \"$work\" update-ref refs/heads/a {elsewhere};; esac",
            ran.display()
        ),
    );

    let (code, _, stderr) =
        run(leftovers(&repo, &repo.work)
            .env("PATH", path)
            .args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("kept a: it moved to"), "{stderr}");
    let ran = std::fs::read_to_string(ran).expect("ran");
    assert!(!ran.contains("branch -D -- a\n"), "{ran}");
    assert!(ran.contains("branch -D -- b\n"), "{ran}");
    assert_eq!(repo.git(&["rev-parse", "a"]), elsewhere);
}

/// Git says which commit it deleted. That must be read whatever the user has set.
#[test]
fn config_and_language_of_the_user_do_not_hide_that_a_branch_moved() {
    let repo = with_three_finished_branches();
    for (key, value) in [
        ("core.abbrev", "4"),
        ("color.ui", "always"),
        ("column.ui", "always"),
    ] {
        repo.git(&["config", key, value]);
    }
    let elsewhere = repo.git(&["rev-parse", "open"]);
    let path = path_with_git(
        &repo,
        &format!(
            "case \"$*\" in *'branch -D -- a'*) \"$git\" -C \"$work\" update-ref refs/heads/a {elsewhere};; esac"
        ),
    );

    let (code, stdout, stderr) = run(leftovers(&repo, &repo.work)
        .env("PATH", path)
        .env("LANG", "de_DE.UTF-8")
        .env("LANGUAGE", "de")
        .env("LC_ALL", "de_DE.UTF-8")
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "core.abbrev")
        .env("GIT_CONFIG_VALUE_0", "4")
        .args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 1, "{stdout}{stderr}");
    assert!(stderr.contains("kept a: it moved to"), "{stderr}");
    assert_eq!(repo.git(&["rev-parse", "a"]), elsewhere);
    assert_eq!(branches(&repo), "a main open");
    assert!(stdout.contains("deleted b (was "), "{stdout}");
}

/// An executable hook of the repository.
fn hook(repo: &Fixture, body: &str) {
    script(repo.work.join(".git/hooks/reference-transaction"), body);
}

/// A hook can stop git from creating the branch again. Then the output has the command.
#[test]
fn branch_that_cannot_be_put_back_comes_with_its_restore_command() {
    let repo = with_three_finished_branches();
    repo.git(&["push", "-q", "-u", "origin", "a"]);
    let elsewhere = repo.git(&["rev-parse", "open"]);
    // Vetoes every new value of `a` that is not the deletion of it.
    let veto = script(
        repo.dir.path().join("veto"),
        "[ \"$1\" = prepared ] && grep -Eq ' 0*[1-9a-f][0-9a-f]* refs/heads/a$' && exit 1\nexit 0",
    );
    let hook = repo.work.join(".git/hooks/reference-transaction");
    // The hook comes after the move, so that only putting the branch back is stopped.
    let path = path_with_git(
        &repo,
        &format!(
            "case \"$*\" in *'branch -D -- a'*) \"$git\" -C \"$work\" update-ref refs/heads/a {elsewhere}; cp '{}' '{}';; esac",
            veto.display(),
            hook.display()
        ),
    );

    let (code, _, stderr) =
        run(leftovers(&repo, &repo.work)
            .env("PATH", path)
            .args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("could not be restored"), "{stderr}");
    let (_, after) = stderr.split_once("restore it with: ").expect("command");
    std::fs::remove_file(hook).expect("remove");
    paste(&repo, after.lines().next().expect("line"));
    assert_eq!(repo.git(&["rev-parse", "a"]), elsewhere);
    assert_eq!(
        repo.git(&["rev-parse", "--abbrev-ref", "a@{upstream}"]),
        "origin/a"
    );
}

#[test]
fn branch_that_a_hook_will_not_let_go_stays_with_its_settings() {
    let repo = with_three_finished_branches();
    repo.git(&["push", "-q", "-u", "origin", "a"]);
    let tip = repo.git(&["rev-parse", "a"]);
    hook(
        &repo,
        "[ \"$1\" = prepared ] && grep -q ' refs/heads/a$' && { echo 'no, not a (was 1234)'; exit 1; }\nexit 0",
    );

    let (code, stdout, stderr) =
        run(leftovers(&repo, &repo.work).args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 1, "{stderr}");
    assert!(stderr.contains("kept a: "), "{stderr}");
    assert!(!stdout.contains("deleted a "), "{stdout}");
    assert_eq!(repo.git(&["rev-parse", "a"]), tip);
    assert_eq!(repo.git(&["config", "branch.a.remote"]), "origin");
    assert_eq!(branches(&repo), "a main open");
}

/// Whichever run deletes a branch, the command that restores it is printed.
#[test]
fn two_runs_at_the_same_time_lose_nothing() {
    let repo = with_three_finished_branches();
    let tips: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|name| repo.git(&["rev-parse", name]))
        .collect();
    let start = || {
        binary(&repo)
            .args(["--delete", "-y", "--no-fetch"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("run")
    };

    let runs = [start(), start()];
    let said: String = runs
        .into_iter()
        .map(|child| {
            let output = child.wait_with_output().expect("wait");
            let code = output.status.code();
            assert!(matches!(code, Some(0 | 1)), "{output:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        })
        .collect();

    for (name, tip) in ["a", "b", "c"].into_iter().zip(tips) {
        let refname = format!("refs/heads/{name}");
        if repo.git(&["for-each-ref", &refname]).is_empty() {
            let restore = restores(&said)
                .into_iter()
                .find(|command| command.contains(&format!("branch '{name}' {tip}")));
            paste(&repo, restore.expect(name));
        }
        assert_eq!(repo.git(&["rev-parse", name]), tip);
    }
}

/// A pipe that nothing reads from any more.
fn closed_pipe() -> std::process::Stdio {
    let (reader, writer) = std::io::pipe().expect("pipe");
    drop(reader);
    writer.into()
}

#[test]
fn nothing_is_deleted_when_the_list_cannot_be_printed() {
    let repo = with_three_finished_branches();

    let output = binary(&repo)
        .args(["--delete", "-y", "--no-fetch"])
        .stdout(closed_pipe())
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn restore_command_reaches_the_user_when_stdout_closes_after_the_list() {
    let repo = with_three_finished_branches();
    let tip = repo.git(&["rev-parse", "a"]);
    let closed = repo.dir.path().join("closed");
    // `git` waits until the test has stopped reading, for ten seconds at most.
    let path = path_with_git(
        &repo,
        &format!(
            "case \"$*\" in *'branch -D'*) n=0; while [ ! -e '{}' ] && [ $n -lt 1000 ]; do sleep 0.01; n=$((n+1)); done;; esac",
            closed.display()
        ),
    );
    let mut child = binary(&repo)
        .env("PATH", path)
        .args(["--delete", "-y", "--no-fetch"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run");
    let mut list = std::io::BufReader::new(child.stdout.take().expect("stdout"));
    let mut line = String::new();
    while !line.contains("open") {
        line.clear();
        assert_ne!(
            std::io::BufRead::read_line(&mut list, &mut line).expect("read"),
            0
        );
    }
    drop(list);
    std::fs::write(&closed, "").expect("write");

    let output = child.wait_with_output().expect("wait");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    // It stops at the first branch that it cannot report on stdout.
    assert_eq!(branches(&repo), "b c main open", "{stderr}");
    paste(&repo, restores(&stderr).first().expect("command"));
    assert_eq!(repo.git(&["rev-parse", "a"]), tip);
}

#[test]
fn restore_commands_reach_the_user_when_json_cannot_be_printed() {
    let repo = with_three_finished_branches();

    let output = binary(&repo)
        .args(["--delete", "-y", "--json", "--no-fetch"])
        .stdout(closed_pipe())
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(1));
    assert_eq!(branches(&repo), "main open");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let commands = restores(&stderr);
    assert_eq!(commands.len(), 3, "{stderr}");
    for command in commands {
        paste(&repo, command);
    }
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn password_in_the_settings_of_a_branch_is_never_printed() {
    for arguments in [["--delete", "-y"].as_slice(), &["--delete", "-y", "--json"]] {
        let repo = with_three_finished_branches();
        let url = "https://me:hunter2@git.example.com/acme/platform.git";
        repo.git(&["config", "branch.a.remote", url]);
        repo.git(&["config", "branch.a.merge", "refs/heads/a"]);
        repo.git(&["config", "branch.b.pushRemote", url]);

        let (code, stdout, stderr) = run(leftovers(&repo, &repo.work)
            .env("RUST_LOG", "trace")
            .arg("--no-fetch")
            .args(arguments));

        assert_eq!(code, 0, "{stderr}");
        assert_eq!(branches(&repo), "main open");
        assert!(!stdout.contains("hunter2"), "{stdout}");
        assert!(!stderr.contains("hunter2"), "{stderr}");
        assert!(stdout.contains("it holds a password"), "{stdout}");
    }
}

/// Git passes `--git-dir` on in `GIT_DIR`, and the printed command names the repository itself.
#[test]
fn deletes_in_the_repository_that_git_dir_names() {
    let repo = with_three_finished_branches();
    let outside = repo.dir.path();
    let tip = repo.git(&["rev-parse", "a"]);

    let (code, stdout, stderr) = run(leftovers(&repo, outside).env("GIT_DIR", "work/.git").args([
        "--delete",
        "-y",
        "--no-fetch",
    ]));

    assert_eq!(code, 0, "{stderr}");
    assert_eq!(branches(&repo), "main open");
    paste(&repo, restores(&stdout).first().expect("command"));
    assert_eq!(repo.git(&["rev-parse", "a"]), tip);
}

#[test]
fn restore_command_works_after_the_worktree_of_the_run_is_gone() {
    let repo = with_three_finished_branches();
    let tip = repo.git(&["rev-parse", "a"]);
    let tree = repo.dir.path().join("tree");
    let path = tree.to_str().expect("path");
    repo.git(&["worktree", "add", "-q", "--detach", path]);

    let (code, stdout, stderr) =
        run(leftovers(&repo, &tree).args(["--delete", "-y", "--no-fetch"]));

    assert_eq!(code, 0, "{stderr}");
    repo.git(&["worktree", "remove", path]);
    paste(&repo, restores(&stdout).first().expect("command"));
    assert_eq!(repo.git(&["rev-parse", "a"]), tip);
}

/// Also where `--json` keeps the report for the end: a run that Ctrl-C ends has told of what it
/// deleted. The signal comes after git has deleted `a`, and before the command has said so.
#[test]
fn ctrl_c_during_a_delete_waits_for_the_restore_command() {
    for arguments in [["--delete", "-y"].as_slice(), &["--delete", "-y", "--json"]] {
        let repo = with_three_finished_branches();
        let tip = repo.git(&["rev-parse", "a"]);
        let path = path_with_git(
            &repo,
            "case \"$*\" in *'branch -D -- a'*) \"$git\" \"$@\"; kill -INT $PPID; exit 0;; esac",
        );

        let output = binary(&repo)
            .env("PATH", path)
            .arg("--no-fetch")
            .args(arguments)
            .output()
            .expect("run");

        assert_eq!(output.status.signal(), Some(2), "{output:?}");
        assert_eq!(branches(&repo), "b c main open");
        let said = if arguments.contains(&"--json") {
            &output.stderr
        } else {
            &output.stdout
        };
        let said = String::from_utf8_lossy(said);
        paste(&repo, restores(&said).first().expect("command"));
        assert_eq!(repo.git(&["rev-parse", "a"]), tip);
    }
}

/// A terminal that is closed: the branch is finished, also when the signal comes twice.
#[test]
fn a_hangup_during_a_delete_finishes_the_branch() {
    let repo = with_three_finished_branches();
    let path = path_with_git(
        &repo,
        "case \"$*\" in *'branch -D -- a'*) \"$git\" \"$@\"; kill -HUP $PPID; sleep 0.2; kill -HUP $PPID; sleep 0.2; exit 0;; esac",
    );
    let mut command = binary(&repo);
    command
        .env("PATH", path)
        .args(["--delete", "-y", "--no-fetch"]);
    // SAFETY: `signal` is safe after a fork, and nothing is allocated. What the tests were
    // started with must not count.
    unsafe {
        command.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_DFL);
            Ok(())
        });
    }

    let output = command.output().expect("run");

    assert_eq!(output.status.signal(), Some(libc::SIGHUP), "{output:?}");
    assert_eq!(branches(&repo), "b c main open");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(restores(&stdout).len(), 1, "{stdout}");
}

/// Such as when a hook hangs: the first signal waits, the second one does not.
#[test]
fn second_ctrl_c_does_not_wait_for_the_delete() {
    let repo = with_three_finished_branches();
    // Signals until the command is gone, for five seconds at most.
    let path = path_with_git(
        &repo,
        "case \"$*\" in *'branch -D -- a'*) n=0; while kill -INT $PPID 2>/dev/null && [ $n -lt 500 ]; do sleep 0.01; n=$((n+1)); done; exit 1;; esac",
    );

    let output = binary(&repo)
        .env("PATH", path)
        .args(["--delete", "-y", "--no-fetch"])
        .output()
        .expect("run");

    assert_eq!(output.status.signal(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("kept a"), "{stderr}");
    assert_eq!(branches(&repo), "a b c main open");
}

#[test]
fn closed_stderr_does_not_end_the_run() {
    let repo = with_three_finished_branches();
    let tree = repo.dir.path().join("tree");
    repo.git(&["worktree", "add", "-q", tree.to_str().expect("path"), "a"]);

    let output = binary(&repo)
        .args(["--delete", "-y", "--json", "--no-fetch"])
        .stderr(closed_pipe())
        .output()
        .expect("run");

    assert_eq!(output.status.code(), Some(1));
    let report: Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(report["kept"][0]["name"], "a");
    assert_eq!(report["deleted"][1]["name"], "c");
    assert_eq!(branches(&repo), "a main open");
}

#[test]
fn a_name_with_a_hidden_character_does_not_pass_for_another() {
    let repo = with_one_branch();
    repo.git(&["branch", "fe\u{200b}at", "feat"]);

    let (_, stdout, stderr) = run(&mut leftovers(&repo, &repo.work));

    assert_eq!(
        stdout, "local     feat\nlocal     fe\\u{200b}at\n",
        "{stderr}"
    );
}
