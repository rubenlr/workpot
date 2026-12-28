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
    let stderr = text(&output.stderr);
    assert_cannot_fool(&stderr);
    (
        output.status.code().expect("code"),
        text(&output.stdout),
        stderr,
    )
}

/// No control, bidi or zero-width character, whatever the names of the branches are.
#[track_caller]
fn assert_cannot_fool(shown: &str) {
    let hidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    assert!(!shown.contains(hidden), "{shown:?}");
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

/// `parent` with `p1` and `p2`, and `child` from it with `c1`. `child` is checked out.
fn stack() -> Fixture {
    let repo = Fixture::new();
    start(&repo, "parent", "main");
    repo.commit("p1");
    repo.commit("p2");
    start(&repo, "child", "parent");
    repo.commit("c1");
    repo
}

/// Merges a commit that `x` and `copy` both have, with a message that names neither.
fn merge_of_unclear_branch(repo: &Fixture) {
    let checked_out = repo.git(&["branch", "--show-current"]);
    start(repo, "x", "main");
    repo.commit("x1");
    repo.git(&["branch", "copy", "x"]);
    repo.git(&["switch", "-q", &checked_out]);
    let merged = repo.git(&["rev-parse", "x"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "work", &merged]);
}

fn forget_reflogs(repo: &Fixture) {
    repo.git(&["reflog", "expire", "--expire=now", "--all"]);
}

fn squash_into_main(repo: &Fixture, name: &str) {
    let checked_out = repo.git(&["branch", "--show-current"]);
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["merge", "-q", "--squash", name]);
    repo.git(&["commit", "-q", "-m", "squashed"]);
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", &checked_out]);
}

/// Name, fork commit and whether it is a top base, of each base.
fn bases(report: &Value) -> Vec<(String, String, bool)> {
    report["bases"]
        .as_array()
        .expect("bases")
        .iter()
        .map(|base| {
            let text = |key: &str| base[key].as_str().expect("text").to_string();
            (
                text("name"),
                text("fork"),
                base["top"].as_bool().expect("top"),
            )
        })
        .collect()
}

fn names_of(report: &Value) -> Vec<String> {
    bases(report).into_iter().map(|(name, ..)| name).collect()
}

fn config(repo: &Fixture, key: &str) -> Vec<u8> {
    std::fs::read(repo.work.join(".git").join(key)).expect("read")
}

fn restore_config(repo: &Fixture, saved: &[u8]) {
    std::fs::write(repo.work.join(".git/config"), saved).expect("write");
}

/// Runs each printed command by itself, from the same config, and asks again.
fn each_command_settles(repo: &Fixture, sure: &[&str]) {
    let (code, stdout, stderr) = run(&mut base(repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    let printed = commands(&stderr);
    assert!(!printed.is_empty(), "{stderr}");
    let saved = config(repo, "config");
    for command in printed {
        paste(repo, command);
        let (code, report) = json(repo, &[]);
        assert_eq!(code, 0, "{command}: {report}");
        let names = names_of(&report);
        for name in sure {
            assert!(
                names.iter().any(|n| n == name),
                "{name} after {command}: {report}"
            );
        }
        assert!(names.len() > sure.len(), "{command}: {report}");
        restore_config(repo, &saved);
    }
}

#[test]
fn every_command_for_an_unclear_merge_settles_it() {
    let repo = Fixture::new();
    start(&repo, "mine", "main");
    repo.commit("own");
    merge_of_unclear_branch(&repo);
    forget_reflogs(&repo);

    let (_, report) = json(&repo, &[]);
    let doubt = &report["doubts"][0];
    assert_eq!(doubt["doubt"], "merge", "{report}");
    assert_eq!(
        doubt["merge"],
        repo.git(&["rev-parse", "mine"]).as_str(),
        "{report}"
    );
    each_command_settles(&repo, &["origin/main"]);
}

#[test]
fn commands_of_two_doubts_about_one_branch_add_up() {
    let repo = moved_apart();
    merge_of_unclear_branch(&repo);
    forget_reflogs(&repo);
    // Old values, more than one, are replaced.
    let saved = config(&repo, "config");

    let (code, _, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!(code, 3, "{stderr}");
    let (set, add) = stderr
        .split_once("then, for this doubt too, add one of:")
        .unwrap_or_else(|| panic!("{stderr}"));
    let (set, add) = (commands(set), commands(add));
    assert_eq!((set.len(), add.len()), (2, 2), "{stderr}");
    for first in &set {
        for second in &add {
            restore_config(&repo, &saved);
            paste(&repo, first);
            paste(&repo, second);
            let chosen = repo.git(&["config", "--get-all", "branch.child.base"]);
            let (code, report) = json(&repo, &[]);
            assert_eq!(code, 0, "{first} {second}: {report}");
            let names = names_of(&report);
            assert_eq!(chosen.lines().count(), 2, "{chosen}");
            for name in chosen.lines() {
                assert!(names.iter().any(|n| n == name), "{name}: {report}");
            }
        }
    }
    let (_, report) = {
        restore_config(&repo, &saved);
        json(&repo, &[])
    };
    let adds = |doubt: usize| report["doubts"][doubt]["settle"][0]["adds"].clone();
    assert_eq!((adds(0), adds(1)), (false.into(), true.into()), "{report}");
}

#[test]
fn a_name_that_fits_several_refs_is_set_with_its_full_name() {
    let repo = stack();
    repo.git(&["branch", "origin/main", "parent"]);
    repo.git(&["config", "--add", "branch.child.base", "parent"]);
    repo.git(&["config", "--add", "branch.child.base", "origin/main"]);

    let (_, report) = json(&repo, &[]);
    let doubt = &report["doubts"][0];
    assert_eq!(
        (&doubt["doubt"], &doubt["name"]),
        (&"ref".into(), &"origin/main".into()),
        "{report}"
    );
    let chosen: Vec<&str> = doubt["settle"]
        .as_array()
        .expect("settle")
        .iter()
        .map(|way| way["base"].as_str().expect("base"))
        .collect();
    assert_eq!(
        chosen,
        ["refs/heads/origin/main", "refs/remotes/origin/main"]
    );
    each_command_settles(&repo, &["parent"]);
}

#[test]
fn a_name_that_git_config_would_take_for_an_option_is_set_with_its_full_name() {
    let repo = moved_apart();
    repo.git(&["update-ref", "refs/heads/-p", "parent"]);
    repo.git(&["update-ref", "-d", "refs/heads/parent"]);
    forget_reflogs(&repo);

    let (_, report) = json(&repo, &[]);
    assert_eq!(
        report["doubts"][0]["settle"][0]["base"], "refs/heads/-p",
        "{report}"
    );
    each_command_settles(&repo, &[]);
}

/// Git allows quotes, `$(...)` and backticks in a branch name, and a folder can have any name.
#[test]
fn commands_are_safe_in_a_shell_whatever_the_names_are() {
    let mut repo = moved_apart();
    let hostile = "q'\"$(touch${IFS}pwned)`touch${IFS}pwned`;ü";
    let mine = "it's$(touch${IFS}pwned)-ö";
    repo.git(&["branch", "-m", "parent", hostile]);
    repo.git(&["branch", "-m", "child", mine]);
    forget_reflogs(&repo);
    let folder = repo.dir.path().join("my \"repo\" $(touch pwned) it's ü");
    std::fs::rename(&repo.work, &folder).expect("rename");
    repo.work = folder;
    let key = format!("branch.{mine}.base");
    let extra = repo.dir.path().join("remote.git");
    repo.git(&[
        "remote",
        "set-url",
        "origin",
        extra.to_str().expect("UTF-8"),
    ]);

    let (code, _, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!(code, 3, "{stderr}");
    let printed = commands(&stderr);
    assert_eq!(printed.len(), 2, "{stderr}");
    for command in printed {
        repo.git(&["config", "--add", &key, "one"]);
        repo.git(&["config", "--add", &key, "two"]);
        paste(&repo, command);
        assert_eq!(repo.git(&["config", "--get-all", &key]).lines().count(), 1);
        let (code, report) = json(&repo, &[]);
        assert_eq!(code, 0, "{command}: {report}");
        repo.git(&["config", "--unset-all", &key]);
    }
    for folder in [repo.dir.path(), repo.work.as_path()] {
        assert!(!folder.join("pwned").exists(), "{}", folder.display());
    }
}

#[test]
fn a_finished_base_stays_named_and_keeps_its_fork() {
    let repo = stack();
    squash_into_main(&repo, "parent");
    merge_of_unclear_branch(&repo);

    let (code, before) = json(&repo, &[]);
    assert_eq!(code, 3, "{before}");
    assert_eq!(before["bases"][0]["finished"][0], "parent", "{before}");
    let way = &before["doubts"][0]["settle"][0];
    paste(&repo, way["command"].as_str().expect("command"));

    assert_eq!(
        repo.git(&["config", "--get-all", "branch.child.base"]),
        "parent\ncopy"
    );
    let (code, after) = json(&repo, &[]);
    assert_eq!(code, 0, "{after}");
    assert_eq!(after["bases"][0]["finished"][0], "parent", "{after}");
    let (_, stdout, _) = run(base(&repo, &repo.work).arg("-v"));
    assert!(
        stdout.contains("  in place of finished: parent\n"),
        "{stdout}"
    );
    // `copy` was cut after `main`, so it takes the place of that as the top base.
    assert_eq!(
        (&after["bases"][0]["name"], &after["bases"][0]["fork"]),
        (&before["bases"][0]["name"], &before["bases"][0]["fork"]),
        "{before} {after}"
    );
}

#[test]
fn a_check_that_fails_has_no_setting() {
    let repo = stack();
    repo.git(&["switch", "-q", "main"]);
    repo.commit("m1");
    repo.git(&["push", "-q", "origin", "main"]);
    repo.git(&["switch", "-q", "child"]);
    repo.git(&["config", "branch.child.base", "parent"]);
    // The check compares contents; the walk of the history does not need them.
    let blob = repo.git(&["rev-parse", "parent:p2"]);
    let (folder, file) = blob.split_at(2);
    std::fs::remove_file(repo.work.join(".git/objects").join(folder).join(file)).expect("remove");

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(
        stderr.contains("warning: cannot judge parent: "),
        "{stderr}"
    );
    assert!(
        stderr.contains("ambiguous: whether parent is finished"),
        "{stderr}"
    );
    assert!(stderr.contains("no setting helps"), "{stderr}");
    assert!(commands(&stderr).is_empty(), "{stderr}");

    let (code, report) = json(&repo, &[]);
    assert_eq!(code, 3);
    assert_eq!(report["doubts"][0]["doubt"], "finished", "{report}");
    assert_eq!(report["doubts"][0]["name"], "parent");
    assert_eq!(report["doubts"][0]["settle"], serde_json::json!([]));
    assert_eq!(report["unjudged"][0]["name"], "parent");
    assert_ne!(report["unjudged"][0]["reason"], "");
}

#[test]
fn branches_that_are_each_others_base_have_no_order() {
    let repo = Fixture::new();
    start(&repo, "other", "main");
    repo.commit("o1");
    start(&repo, "mine", "main");
    repo.commit("own");
    merge(&repo, "other");
    repo.git(&["switch", "-q", "other"]);
    repo.commit("o2");
    repo.git(&[
        "merge",
        "-q",
        "--no-ff",
        "-m",
        "Merge branch 'mine' into other",
        "mine~1",
    ]);
    forget_reflogs(&repo);

    let (code, stdout, stderr) = run(base(&repo, &repo.work).arg("mine"));
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(
        stderr.contains("ambiguous: mine, other are each other's base"),
        "{stderr}"
    );
    let (code, report) = json(&repo, &["mine"]);
    assert_eq!(code, 3);
    assert_eq!(report["status"], "ambiguous");
    assert_eq!(report["unordered"], serde_json::json!([["mine", "other"]]));
}

#[test]
fn a_source_that_is_gone_is_noted_and_changes_no_exit_code() {
    let repo = stack();
    repo.git(&["branch", "-q", "-D", "parent"]);

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "origin/main\n"), "{stderr}");
    assert!(
        stderr.contains("it was created from parent, which no longer exists"),
        "{stderr}"
    );
    let (_, report) = json(&repo, &[]);
    assert_eq!(report["notes"][0]["note"], "source-gone", "{report}");
    assert_eq!(report["notes"][0]["name"], "parent");
}

#[test]
fn a_merged_branch_that_is_gone_is_noted() {
    let repo = Fixture::new();
    start(&repo, "x", "main");
    repo.commit("x1");
    start(&repo, "mine", "main");
    repo.commit("own");
    merge(&repo, "x");
    repo.git(&["branch", "-q", "-D", "x"]);

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (0, "origin/main\n"), "{stderr}");
    let commit = repo.git(&["rev-parse", "mine"]);
    let short = &commit[..12];
    assert!(
        stderr.contains(&format!("note: x, merged with {short}, no longer exists")),
        "{stderr}"
    );
    let (_, report) = json(&repo, &[]);
    assert_eq!(report["notes"][0]["note"], "merged-gone", "{report}");
    assert_eq!(report["notes"][0]["merge"], commit.as_str());
}

#[test]
fn finished_bases_that_name_each_other_are_noted_as_a_circle() {
    let repo = stack();
    repo.git(&["switch", "-q", "main"]);
    repo.land("child");
    repo.git(&["switch", "-q", "child"]);
    repo.git(&["config", "branch.child.base", "parent"]);
    repo.git(&["config", "branch.parent.base", "child"]);

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (4, ""), "{stderr}");
    assert!(stderr.contains("lead in a circle: child, "), "{stderr}");
    let (code, report) = json(&repo, &[]);
    assert_eq!(code, 4);
    assert_eq!(report["notes"][0]["note"], "cycle", "{report}");
    assert_eq!(report["notes"][0]["path"][0], "child");
}

#[test]
fn a_branch_without_common_history_has_no_base() {
    let repo = Fixture::new();
    repo.git(&["switch", "-q", "--orphan", "alone"]);
    repo.commit("a1");

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (4, ""));
    assert!(
        stderr.contains("there is no common history with any target"),
        "{stderr}"
    );
    let (code, report) = json(&repo, &[]);
    assert_eq!(code, 4);
    assert_eq!(report["status"], "no-base");
    assert_eq!(report["notes"][0]["note"], "no-common-history");
}

#[test]
fn a_base_that_names_the_branch_itself_is_said() {
    let repo = stack();
    repo.git(&["config", "--add", "branch.child.base", "child"]);
    repo.git(&["config", "--add", "branch.child.base", "parent"]);

    let (code, stdout, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!((code, stdout.as_str()), (3, ""), "{stderr}");
    assert!(stderr.contains("which is the branch itself"), "{stderr}");
    let (_, report) = json(&repo, &[]);
    assert_eq!(report["notes"][0]["note"], "explicit-itself", "{report}");
}

/// The words between backticks.
fn quoted(text: &str) -> std::collections::BTreeSet<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// What follows `start` in `text`, up to `end`.
fn part<'a>(text: &'a str, start: &str, end: &str) -> &'a str {
    let rest = text.split_once(start).expect(start).1;
    rest.split_once(end).expect(end).0
}

#[test]
fn docs_and_code_name_the_same_json_values() {
    let docs = include_str!("../../../docs/git-commands.md");
    let docs = docs.split_once("\n## `git base`").expect("section").1;
    let code = include_str!("../src/bin/git-base/report.rs");
    let written = |start: &str, end: &str| -> std::collections::BTreeSet<&str> {
        part(code, start, end)
            .split('"')
            .skip(1)
            .step_by(2)
            .collect()
    };

    let status = quoted(part(docs, "| `status`    |", "\n"));
    assert_eq!(status, written("fn status_name", "\n}\n"));
    let reasons: std::collections::BTreeSet<&str> = part(docs, "| `reason`          |", "\n\n")
        .lines()
        .skip(2)
        .filter_map(|row| row.split('`').nth(1))
        .collect();
    assert_eq!(reasons, written("match &base.reason {", "};"));
    let mut doubts = quoted(part(docs, "A doubt is ", ". `candidates`"));
    doubts.retain(|word| !["merge", "name"].contains(word));
    doubts.insert("merge");
    assert_eq!(doubts, written("match &ambiguity.doubt {", "};"));
    let notes = quoted(part(docs, "A note is ", "\n"));
    let mut in_code = written("fn note_row", "\n}\n");
    // Who set an explicit base, not a note.
    in_code.retain(|word| !["config", "caller"].contains(word));
    assert_eq!(notes, in_code);
}

#[test]
fn a_run_changes_no_file_of_the_repository() {
    let repo = moved_apart();
    squash_into_main(&repo, "parent");
    repo.commit("untracked-later");
    std::fs::write(repo.work.join("staged"), "staged").expect("write");
    repo.git(&["add", "staged"]);
    // As after an edit that the index has not seen yet.
    std::fs::write(repo.work.join("child"), "child").expect("write");
    let before = snapshot(&repo.work);

    for args in [&["-v"][..], &["--json"][..], &[][..]] {
        run(base(&repo, &repo.work).args(args));
    }

    assert!(snapshot(&repo.work) == before, "a file changed");
}

/// Every file below `folder` with its content.
fn snapshot(folder: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let mut files = std::collections::BTreeMap::new();
    for entry in std::fs::read_dir(folder).expect("folder") {
        let path = entry.expect("entry").path();
        if path.is_dir() {
            files.extend(snapshot(&path));
        } else {
            files.insert(path.clone(), std::fs::read(&path).expect("file"));
        }
    }
    files
}

/// Naming a branch that no longer exists would leave the base missing, so what took its place is
/// named.
#[test]
fn a_finished_base_that_was_deleted_is_written_as_what_took_its_place() {
    let repo = stack();
    // Cut before the parent lands, so that its fork commit is one that the parent contains.
    repo.git(&["switch", "-q", "main"]);
    start(&repo, "x", "main");
    repo.commit("x1");
    repo.git(&["branch", "copy", "x"]);
    repo.git(&["switch", "-q", "child"]);
    squash_into_main(&repo, "parent");
    repo.git(&["branch", "-q", "-D", "parent"]);
    let merged = repo.git(&["rev-parse", "x"]);
    repo.git(&["merge", "-q", "--no-ff", "-m", "work", &merged]);
    let (_, report) = json(&repo, &[]);
    assert_eq!(report["bases"][0]["finished"][0], "parent", "{report}");

    each_command_settles(&repo, &["origin/main"]);
}

/// `top` is clearly built on `child`; which of `child` and `parent` is built on the other is not
/// clear, and `upper` has merged `top` and `parent`.
#[test]
fn a_doubt_two_branches_down_sets_the_base_of_the_branch_that_has_it() {
    let repo = moved_apart();
    start(&repo, "top", "child");
    repo.commit("top");
    forget_reflogs(&repo);
    start(&repo, "upper", "main");
    merge(&repo, "parent");
    merge(&repo, "top");

    let (code, report) = json(&repo, &[]);
    assert_eq!(code, 3, "{report}");
    let doubts = report["doubts"].as_array().expect("doubts");
    let doubt = doubts
        .iter()
        .find(|doubt| doubt["name"] == "top")
        .unwrap_or_else(|| panic!("{report}"));
    let ways = doubt["settle"].as_array().expect("settle");
    assert!(
        !ways.is_empty() && ways.iter().all(|way| way["branch"] == "child"),
        "{report}"
    );
}

#[test]
fn verbose_says_why_each_base_was_taken() {
    let repo = stack();
    let how = |revision: &str| {
        let (_, stdout, stderr) = run(base(&repo, &repo.work).args(["-v", revision]));
        let found = stdout.lines().filter(|line| line.starts_with("  found: "));
        (found.map(str::to_string).collect::<Vec<_>>(), stderr)
    };
    let found = |text: &str| (vec![format!("  found: {text}")], String::new());
    let commit = repo.git(&["rev-parse", "main"]);

    assert_eq!(how(&commit), found("the target that was left last"));
    forget_reflogs(&repo);
    assert_eq!(how("child"), found("a parent that is contained"));
    repo.git(&["config", "branch.child.base", "parent"]);
    assert_eq!(how("child"), found("named by branch.<name>.base"));
    repo.git(&["config", "--unset", "branch.child.base"]);
    repo.git(&["switch", "-q", "parent"]);
    repo.commit("p3");
    squash_into_main(&repo, "parent");
    let (_, report) = json(&repo, &["child"]);
    assert_eq!(report["bases"][0]["finished"][0], "parent", "{report}");

    let (code, _, stderr) = run(base(&repo, &repo.work).args(["-v", "main"]));
    assert_eq!(
        (code, stderr.as_str()),
        (4, "this branch is protected: it has no base\n")
    );
}

/// `release/1` was cut from `main` and has no commits of its own, so both are equally near.
#[test]
fn verbose_says_that_a_tie_gave_the_default_branch() {
    let repo = Fixture::new();
    repo.git(&["push", "-q", "origin", "main:release/1"]);
    start(&repo, "feat", "main");
    repo.commit("work");
    forget_reflogs(&repo);

    let (code, stdout, stderr) = run(base(&repo, &repo.work).arg("-v"));

    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("found: the default branch, as several targets are equally near"),
        "{stdout}"
    );
}

/// Every name that is said on stderr: `run` checks that none of them can fool.
#[test]
fn hidden_characters_are_written_out_in_candidates_and_notes() {
    let repo = moved_apart();
    let hostile = "par\u{200b}ent\u{202e}";
    repo.git(&["branch", "-m", "parent", hostile]);
    forget_reflogs(&repo);

    let (code, _, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!(code, 3, "{stderr}");
    assert!(
        stderr.contains("candidate: par\\u{200b}ent\\u{202e}\n"),
        "{stderr}"
    );
    each_command_settles(&repo, &[]);

    repo.git(&["config", "branch.child.base", "no\u{202e}where"]);
    let (code, _, stderr) = run(&mut base(&repo, &repo.work));
    assert_eq!(code, 4, "{stderr}");
    assert!(stderr.contains("names no\\u{202e}where"), "{stderr}");
}

/// `a` and `b` name each other as bases, and `b` names `child` too, whose own base is not clear.
/// The way down to it must not go around.
#[test]
fn a_doubt_below_branches_that_name_each_other_is_still_found() {
    let repo = moved_apart();
    for name in ["a", "b"] {
        start(&repo, name, "main");
        repo.commit(name);
    }
    forget_reflogs(&repo);
    repo.git(&["config", "branch.a.base", "b"]);
    repo.git(&["config", "--add", "branch.b.base", "a"]);
    repo.git(&["config", "--add", "branch.b.base", "child"]);
    start(&repo, "upper", "main");
    merge(&repo, "a");

    let (code, report) = json(&repo, &[]);

    assert_eq!(code, 3, "{report}");
    let doubt = &report["doubts"][0];
    assert_eq!(
        (&doubt["doubt"], &doubt["name"]),
        (&"order".into(), &"a".into()),
        "{report}"
    );
    let ways = doubt["settle"].as_array().expect("settle");
    assert!(
        !ways.is_empty() && ways.iter().all(|way| way["branch"] == "child"),
        "{report}"
    );
}

/// What `git base` of `mine` prints, and the ref that git reads that as.
#[track_caller]
fn printed_and_read(repo: &Fixture) -> (String, String) {
    let (code, stdout, stderr) = run(base(repo, &repo.work).arg("mine"));
    assert_eq!(code, 0, "{stderr}");
    let name = stdout.trim_end();
    let read = repo.git(&["rev-parse", "--symbolic-full-name", name]);
    (name.to_string(), read)
}

/// `mine` with `top` as its only top base.
fn on_top_of(top: &str) -> Fixture {
    let repo = Fixture::new();
    start(&repo, "parser", "main");
    repo.commit("parser");
    if top != "parser" {
        repo.git(&["update-ref", &format!("refs/heads/{top}"), "parser"]);
        repo.git(&["switch", "-q", "main"]);
        repo.git(&["branch", "-q", "-D", "parser"]);
    }
    repo.git(&["switch", "-q", "-c", "mine", "main"]);
    repo.commit("own");
    repo.git(&["config", "branch.mine.base", &format!("refs/heads/{top}")]);
    repo
}

#[test]
fn a_printed_name_is_one_that_git_reads_as_the_base() {
    let repo = on_top_of("parser");
    let full = "refs/heads/parser".to_string();
    assert_eq!(
        printed_and_read(&repo),
        ("parser".to_string(), full.clone())
    );

    repo.git(&["tag", "parser", "main"]);
    assert_eq!(printed_and_read(&repo), (full.clone(), full));

    let repo = on_top_of("-x");
    assert_eq!(printed_and_read(&repo).0, "refs/heads/-x");
}

#[test]
fn a_local_branch_named_like_a_remote_one_does_not_take_its_place() {
    let repo = Fixture::new();
    start(&repo, "mine", "main");
    repo.commit("own");
    repo.git(&["branch", "origin/main", "mine"]);

    let full = "refs/remotes/origin/main".to_string();
    assert_eq!(printed_and_read(&repo), (full.clone(), full));
}

#[test]
fn a_reader_that_stops_early_is_no_error() {
    for args in [&[][..], &["-v"], &["--json"]] {
        let repo = several_bases();
        let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("git-base"));
        common::isolate(&mut command, repo.dir.path());
        let (reader, writer) = std::io::pipe().expect("pipe");
        drop(reader);

        let output = command
            .current_dir(&repo.work)
            .args(args)
            .stdout(writer)
            .output()
            .expect("run");

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!((output.status.code(), &*stderr), (Some(0), ""), "{args:?}");
    }
}

#[test]
fn a_command_of_a_further_doubt_does_nothing_on_its_own() {
    let repo = moved_apart();
    merge_of_unclear_branch(&repo);
    forget_reflogs(&repo);
    let (_, _, stderr) = run(&mut base(&repo, &repo.work));
    let (_, add) = stderr
        .split_once("then, for this doubt too, add one of:")
        .unwrap_or_else(|| panic!("{stderr}"));
    assert!(
        stderr.contains("and then add one for each further doubt:"),
        "{stderr}"
    );
    let saved = config(&repo, "config");

    for command in commands(add) {
        let mut shell = std::process::Command::new("sh");
        common::isolate(&mut shell, repo.dir.path());
        let status = shell.args(["-c", command]).status().expect("sh");

        assert!(!status.success(), "{command}");
        assert_eq!(config(&repo, "config"), saved, "{command}");
    }
}

#[test]
fn a_command_of_a_linked_worktree_works_when_that_is_gone() {
    let repo = moved_apart();
    repo.git(&["switch", "-q", "main"]);
    repo.git(&["worktree", "add", "-q", "../linked", "child"]);
    let linked = repo.dir.path().join("linked");
    let (_, _, stderr) = run(&mut base(&repo, &linked));
    let command = commands(&stderr)[0].to_string();
    repo.git(&["worktree", "remove", "../linked"]);

    paste(&repo, &command);

    assert_eq!(repo.git(&["config", "branch.child.base"]), "parent");
}

#[test]
fn a_branch_that_cannot_be_read_is_said() {
    let repo = several_bases();
    let tip = repo.git(&["rev-parse", "parser"]);
    repo.git(&["pack-refs", "--all"]);
    let packed = repo.work.join(".git/packed-refs");
    // Without its header, which says that the file is sorted, git sorts it itself.
    let mut refs: Vec<u8> = std::fs::read_to_string(&packed)
        .expect("packed-refs")
        .lines()
        .filter(|line| !line.starts_with('#'))
        .flat_map(|line| format!("{line}\n").into_bytes())
        .collect();
    refs.extend(format!("{tip} refs/heads/zz-").into_bytes());
    refs.extend(b"\xff\n");
    std::fs::write(&packed, refs).expect("write");

    let (code, _, stderr) = run(&mut base(&repo, &repo.work));

    assert!(
        stderr.contains("warning: cannot judge zz-"),
        "{code} {stderr}"
    );
    let (_, report) = json(&repo, &[]);
    assert_eq!(
        report["unjudged"].as_array().map(Vec::len),
        Some(1),
        "{report}"
    );
}
