//! `git base` as git and a shell run it.

#[path = "../../workpot-git/tests/common/mod.rs"]
mod common;

use assert_cmd::Command;
use common::{Fixture, REPO_ENV, environment};
use serde_json::Value;
use std::path::Path;

fn base(repo: &Fixture, folder: &Path) -> Command {
    let mut command = Command::cargo_bin("git-base").expect("binary");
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

fn json(repo: &Fixture, args: &[&str]) -> (i32, Value) {
    let (code, stdout, stderr) = run(base(repo, &repo.work).arg("--json").args(args));
    let document = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stderr}"));
    (code, document)
}

fn start(repo: &Fixture, name: &str, from: &str) {
    repo.git(&["switch", "-q", "-c", name, from]);
}

fn merge(repo: &Fixture, name: &str) {
    repo.git(&["merge", "-q", "--no-ff", "--no-edit", name]);
}

/// `mine` was created from `main`, then a release and a feature were merged in, and `main` moved
/// on. `mine` is checked out.
fn several_bases() -> Fixture {
    let repo = Fixture::new();
    start(&repo, "release/2.0", "main");
    repo.commit("release");
    repo.git(&["push", "-q", "origin", "release/2.0"]);
    start(&repo, "parser", "main");
    repo.commit("parser");
    start(&repo, "mine", "main");
    repo.commit("mine");
    merge(&repo, "origin/release/2.0");
    merge(&repo, "parser");
    repo.git(&["switch", "-q", "main"]);
    repo.commit("later");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", "mine"]);
    repo
}

/// `parent` and `child` both have commits that the other lacks, and there is no reflog that says
/// which was created from which. `child` is checked out.
fn moved_apart() -> Fixture {
    let repo = Fixture::new();
    start(&repo, "parent", "main");
    repo.commit("first");
    start(&repo, "child", "parent");
    repo.commit("child");
    repo.git(&["switch", "-q", "parent"]);
    repo.commit("second");
    repo.git(&["switch", "-q", "child"]);
    repo.git(&["reflog", "expire", "--expire=now", "--all"]);
    repo
}

/// The commands that are printed to set a base.
fn commands(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("git --git-dir="))
        .collect()
}

/// As a user pastes it.
fn paste(repo: &Fixture, command: &str) {
    let mut shell = std::process::Command::new("sh");
    common::isolate(&mut shell, repo.dir.path());
    let status = shell
        .current_dir(repo.dir.path())
        .args(["-c", command])
        .status()
        .expect("sh");
    assert!(status.success(), "{command}");
}

#[test]
fn prints_the_top_bases_of_the_current_branch_in_merge_order() {
    let repo = several_bases();

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));

    assert_eq!(
        (code, stdout.as_str(), stderr.as_str()),
        (0, "origin/release/2.0\nparser\n", "")
    );
}

#[test]
fn a_ref_and_another_repository_can_be_named() {
    let repo = several_bases();
    repo.git(&["switch", "-q", "main"]);

    let (code, stdout, stderr) = run(base(&repo, &repo.work).arg("mine"));
    assert_eq!(
        (code, stdout.as_str()),
        (0, "origin/release/2.0\nparser\n"),
        "{stderr}"
    );

    let (code, stdout, stderr) =
        run(base(&repo, repo.dir.path()).args(["-C", "work", "origin/release/2.0"]));
    assert_eq!((code, stdout.as_str()), (4, ""), "{stderr}");

    let (code, stdout, stderr) = run(base(&repo, repo.dir.path()).args(["-C", "work", "parser"]));
    assert_eq!((code, stdout.as_str()), (0, "origin/main\n"), "{stderr}");
}

#[test]
fn a_detached_head_is_read_as_a_commit() {
    let repo = several_bases();
    repo.git(&["switch", "-q", "--detach", "parser"]);

    let (code, report) = json(&repo, &[]);

    assert_eq!(code, 0, "{report}");
    assert_eq!(report["branch"], Value::Null);
    assert_eq!(report["commit"], repo.git(&["rev-parse", "HEAD"]).as_str());
    assert_eq!(report["bases"][0]["name"], "origin/main");
}

#[test]
fn verbose_shows_every_base_with_how_it_was_found() {
    let repo = several_bases();
    let short = |name: &str| repo.git(&["rev-parse", name])[..12].to_string();
    let fork = |name: &str| repo.git(&["merge-base", "mine", name])[..12].to_string();

    let (code, stdout, stderr) = run(base(&repo, &repo.work).arg("-v"));

    assert_eq!((code, stderr.as_str()), (0, ""));
    let expected = format!(
        "origin/main\n  found: created from it\n  fork: {}\n\
         origin/release/2.0  (top)\n  found: merged in with {}\n  fork: {}\n  \
         bases below: origin/main\n  behind: origin/main by 1 commit\n\
         parser  (top)\n  found: merged in with {}\n  fork: {}\n  \
         bases below: origin/main\n  behind: origin/main by 1 commit\n",
        fork("origin/main"),
        short("mine~1"),
        fork("origin/release/2.0"),
        short("mine"),
        fork("parser"),
    );
    assert_eq!(stdout, expected);
}

#[test]
fn json_has_every_key() {
    let repo = Fixture::new();
    repo.branch_with_commit("feat");
    let main = repo.git(&["rev-parse", "main"]);

    let (code, report) = json(&repo, &["feat"]);

    assert_eq!(code, 0);
    assert_eq!(
        report,
        serde_json::json!({
            "schema": 1,
            "status": "found",
            "branch": "feat",
            "commit": repo.git(&["rev-parse", "feat"]),
            "bases": [{
                "name": "origin/main",
                "ref": "refs/remotes/origin/main",
                "commit": main,
                "fork": main,
                "reason": "created-from",
                "merge": null,
                "top": true,
                "below": [],
                "behind": [],
                "finished": [],
            }],
            "doubts": [],
            "unordered": [],
            "notes": [],
            "unjudged": [],
        })
    );
}

#[test]
fn protected_branch_has_no_base_and_prints_nothing() {
    let repo = Fixture::new();

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str(), stderr.as_str()), (4, "", ""));

    let (code, report) = json(&repo, &[]);
    assert_eq!(code, 4);
    assert_eq!(report["status"], "protected");
    assert_eq!(report["bases"], serde_json::json!([]));
}

#[test]
fn an_explicit_base_that_is_gone_is_no_base() {
    let repo = Fixture::new();
    start(&repo, "feat", "main");
    repo.git(&["config", "branch.feat.base", "nowhere"]);

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (4, ""));
    assert!(
        stderr.contains("branch.<name>.base names nowhere"),
        "{stderr}"
    );

    let (_, report) = json(&repo, &[]);
    assert_eq!(report["status"], "no-base");
    assert_eq!(report["notes"][0]["note"], "explicit-gone");
    assert_eq!(report["notes"][0]["by"], "config");
}

#[test]
fn printed_command_settles_an_ambiguous_base() {
    let repo = moved_apart();

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));

    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(stderr.contains("candidate: parent"), "{stderr}");
    let commands = commands(&stderr);
    assert_eq!(commands.len(), 2, "{stderr}");
    // Also over a key that already has several values, and when it is run again.
    repo.git(&["config", "--add", "branch.child.base", "parent"]);
    repo.git(&["config", "--add", "branch.child.base", "nowhere"]);
    paste(&repo, commands[0]);
    paste(&repo, commands[0]);
    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "parent\n"), "{stderr}");
}

#[test]
fn printed_command_keeps_the_bases_that_are_sure() {
    let repo = moved_apart();
    start(&repo, "extra", "main");
    repo.commit("extra");
    repo.git(&["switch", "-q", "child"]);
    merge(&repo, "extra");

    let (code, report) = json(&repo, &[]);

    assert_eq!(code, 3, "{report}");
    assert_eq!(report["status"], "ambiguous");
    assert_eq!(report["doubts"][0]["doubt"], "source");
    let settle = &report["doubts"][0]["settle"][0];
    assert_eq!(settle["branch"], "child");
    assert_eq!(settle["base"], "parent");
    paste(&repo, settle["command"].as_str().expect("command"));
    assert_eq!(
        repo.git(&["config", "--get-all", "branch.child.base"]),
        "extra\nparent"
    );
    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "extra\nparent\n"), "{stderr}");
}

/// `upper` merged `parent` and `child`, and which of those is built on the other is what the two
/// of them do not say.
#[test]
fn doubt_about_a_lower_branch_sets_the_base_of_that_branch() {
    let repo = moved_apart();
    start(&repo, "upper", "main");
    merge(&repo, "parent");
    merge(&repo, "child");

    for (branch, base) in [("child", "parent"), ("parent", "origin/main")] {
        let (code, report) = json(&repo, &[]);
        assert_eq!(code, 3, "{report}");
        let doubts = report["doubts"].as_array().expect("doubts");
        let doubt = doubts
            .iter()
            .find(|doubt| doubt["name"] == branch)
            .unwrap_or_else(|| panic!("{report}"));
        assert_eq!(doubt["doubt"], "order");
        let settle = doubt["settle"]
            .as_array()
            .expect("settle")
            .iter()
            .find(|way| way["branch"] == branch && way["base"] == base)
            .unwrap_or_else(|| panic!("{report}"));
        paste(&repo, settle["command"].as_str().expect("command"));
    }

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "child\n"), "{stderr}");
}

#[test]
fn commit_in_doubt_has_no_setting() {
    let repo = moved_apart();
    let tip = repo.git(&["rev-parse", "child"]);

    let (code, stdout, stderr) = run(base(&repo, &repo.work).arg(&tip));

    assert_eq!((code, stdout.as_str()), (3, ""));
    assert!(commands(&stderr).is_empty(), "{stderr}");
    assert!(
        stderr.contains(&format!("git branch <name> {tip}")),
        "{stderr}"
    );
}

#[test]
fn name_with_hidden_characters_cannot_pass_for_another() {
    let repo = Fixture::new();
    let hostile = "par\u{200b}ser\u{202e}";
    start(&repo, hostile, "main");
    repo.commit("work");
    start(&repo, "upper", hostile);

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!(
        (code, stdout.as_str()),
        (0, "par\\u{200b}ser\\u{202e}\n"),
        "{stderr}"
    );

    // Scripts get the name as git has it.
    let (_, report) = json(&repo, &[]);
    assert_eq!(report["bases"][0]["name"], hostile);
}

#[test]
fn wrong_usage_exits_with_2_and_an_unknown_ref_with_1() {
    let repo = Fixture::new();

    let (code, stdout, _) = run(base(&repo, &repo.work).args(["one", "two"]));
    assert_eq!((code, stdout.as_str()), (2, ""));

    let (code, stdout, stderr) = run(base(&repo, &repo.work).args(["--json", "nowhere"]));
    assert_eq!((code, stdout.as_str()), (1, ""));
    assert!(stderr.contains("names no commit"), "{stderr}");

    let (code, stdout, _) = run(base(&repo, &repo.work).arg("--version"));
    assert_eq!(
        (code, stdout),
        (0, format!("git base {}\n", env!("CARGO_PKG_VERSION")))
    );
}

#[test]
fn it_uses_no_network_and_writes_nothing() {
    let repo = several_bases();
    repo.git(&["remote", "set-url", "origin", "../nowhere.git"]);
    let before = repo.git(&["for-each-ref"]);
    let config = std::fs::read(repo.work.join(".git/config")).expect("config");

    let (code, _, stderr) = run(base(&repo, &repo.work).arg("-v"));

    assert_eq!((code, stderr.as_str()), (0, ""));
    assert_eq!(repo.git(&["for-each-ref"]), before);
    assert_eq!(
        std::fs::read(repo.work.join(".git/config")).expect("config"),
        config
    );
}
