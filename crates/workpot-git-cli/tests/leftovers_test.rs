//! `git leftovers` as git and a shell run it.

#[path = "../../workpot-git/tests/common/mod.rs"]
mod common;

use assert_cmd::Command;
use common::{Fixture, REPO_ENV, environment};
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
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
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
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

    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("pty");
    grantpt(&master).expect("grant");
    unlockpt(&master).expect("unlock");
    let terminal = ptsname(&master, Vec::new()).expect("name");
    let terminal = rustix::fs::open(
        terminal.as_c_str(),
        rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY,
        rustix::fs::Mode::empty(),
    )
    .expect("terminal");
    let mut command = std::process::Command::new(assert_cmd::cargo::cargo_bin("git-leftovers"));
    common::isolate(&mut command, repo.dir.path());
    let status = command
        .current_dir(&repo.work)
        .env("GIT_SSH_COMMAND", &ssh)
        .env("GPG_TTY", "the-terminal")
        .stdin(std::fs::File::from(terminal))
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
