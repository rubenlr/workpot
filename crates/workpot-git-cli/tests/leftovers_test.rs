//! `git leftovers` as git and a shell run it.

#[path = "../../workpot-git/tests/common/mod.rs"]
mod common;

use assert_cmd::Command;
use common::{Fixture, REPO_ENV, environment};
use serde_json::Value;
use std::path::Path;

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
        format!("local    feat\nnew      reset  (took off {short})\n")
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
        })
    );
}

#[test]
fn no_fetch_keeps_the_last_known_remote_branches() {
    let repo = with_one_branch();
    repo.git(&["push", "-q", "-u", "origin", "feat"]);
    repo.delete_on_remote("feat");

    let (code, stdout, _) = run(leftovers(&repo, &repo.work).arg("--no-fetch"));
    assert_eq!((code, stdout.as_str()), (0, "tracked  feat\n"));

    let (code, stdout, _) = run(&mut leftovers(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "gone     feat\n"));
}

#[test]
fn repo_can_be_named_from_another_folder() {
    let repo = with_one_branch();
    let outside = repo.dir.path();

    let (code, stdout, stderr) = run(leftovers(&repo, outside).args(["-C", "work"]));

    assert_eq!((code, stdout.as_str()), (0, "local    feat\n"), "{stderr}");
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
    assert_eq!(String::from_utf8_lossy(&output.stdout), "gone     feat\n");
}

#[test]
fn remote_that_cannot_be_reached_is_warned_about() {
    let repo = with_one_branch();
    repo.git(&["remote", "set-url", "origin", "../nowhere.git"]);

    let (code, stdout, stderr) = run(&mut leftovers(&repo, &repo.work));

    assert_eq!((code, stdout.as_str()), (1, "local    feat\n"));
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

#[test]
fn wrong_usage_exits_with_2() {
    let repo = Fixture::new();

    let (code, _, _) = run(leftovers(&repo, &repo.work).arg("--nope"));
    assert_eq!(code, 2);
    let (code, stdout, _) = run(leftovers(&repo, &repo.work).arg("-h"));
    assert_eq!(code, 0);
    assert!(stdout.contains("git leftovers"), "{stdout}");
}
