//! `workpot` commands that change one repo: its place in the catalog, its branch, its remote.

mod common;

use common::Home;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Output of `git <args>` in `folder`; panics on failure.
fn git(folder: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    workpot_core::infra::git::prepare_git_command(&mut command, "git");
    let output = command
        .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
        .args(args)
        .current_dir(folder)
        .output()
        .expect("git");
    let printed = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?}: {printed}");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn write_script(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, script).expect("script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

/// The cataloged repo `work`: a clone of `origin.git` on `main`, with the file `a`. The branch
/// `feature` changes that file.
struct Scene {
    home: Home,
    work: PathBuf,
}

impl Scene {
    fn new() -> Self {
        Self::with_config("")
    }

    fn with_config(config: &str) -> Self {
        let home = Home::new();
        let config_file = home.config_file();
        fs::create_dir_all(config_file.parent().expect("parent")).expect("mkdir");
        fs::write(config_file, config).expect("config");
        let root = home.path().canonicalize().expect("path");
        git(&root, &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git(&root, &["init", "-q", "-b", "main", "work"]);
        let work = root.join("work");
        fs::write(work.join("a"), "main").expect("write");
        git(&work, &["add", "a"]);
        git(&work, &["commit", "-q", "-m", "main"]);
        git(&work, &["remote", "add", "origin", "../origin.git"]);
        git(&work, &["push", "-q", "-u", "origin", "main"]);
        git(&work, &["switch", "-q", "-c", "feature"]);
        fs::write(work.join("a"), "feature").expect("write");
        git(&work, &["commit", "-q", "-a", "-m", "feature"]);
        git(&work, &["switch", "-q", "main"]);
        let scene = Self { home, work };
        scene.ok(&["repo", "add", scene.work.to_str().expect("utf8")]);
        scene
    }

    /// Standard output of a command that succeeds.
    fn ok(&self, args: &[&str]) -> String {
        let output = self.home.output(args);
        let printed = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{args:?}: {printed}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Standard error of a command that fails with status 1.
    fn fails(&self, args: &[&str]) -> String {
        let output = self.home.output(args);
        let printed = String::from_utf8_lossy(&output.stderr).into_owned();
        assert_eq!(output.status.code(), Some(1), "{args:?}: {printed}");
        assert!(output.stdout.is_empty(), "{output:?}");
        printed
    }

    fn head(&self) -> String {
        git(&self.work, &["branch", "--show-current"])
    }

    fn remote_tip(&self, branch: &str) -> String {
        let origin = self.work.with_file_name("origin.git");
        git(&origin, &["rev-parse", branch])
    }

    /// Commit something to `main` that the remote does not have.
    fn commit(&self, text: &str) -> String {
        fs::write(self.work.join("a"), text).expect("write");
        git(&self.work, &["commit", "-q", "-a", "-m", text]);
        git(&self.work, &["rev-parse", "HEAD"])
    }
}

#[test]
fn pin_moves_a_repo_to_the_top_until_the_limit_is_reached() {
    let scene = Scene::with_config("max_pinned = 1\nmin_recent_count = 1\n");
    let second = scene.work.with_file_name("a-second");
    git(scene.home.path(), &["init", "-q", "a-second"]);
    scene.ok(&["repo", "add", second.to_str().expect("utf8")]);
    let first_row = || scene.ok(&["list"]).lines().next().map(str::to_string);

    scene.ok(&["pin", "work"]);
    assert!(first_row().expect("row").contains("work"));

    let message = scene.fails(&["pin", "a-second"]);
    assert!(message.contains("max 1 pinned repos"), "{message}");
    assert!(message.contains("max_pinned"), "{message}");

    scene.ok(&["unpin", "work"]);
    scene.ok(&["pin", "a-second"]);
    assert!(first_row().expect("row").contains("a-second"));
    let message = scene.fails(&["unpin", "absent"]);
    assert!(message.contains("absent"), "{message}");
}

#[test]
fn alias_is_set_used_and_cleared() {
    let scene = Scene::new();

    scene.ok(&["alias", "work", "-web tools"]);
    assert!(scene.ok(&["list"]).contains("-web tools"));

    let too_long = "a".repeat(65);
    let message = scene.fails(&["alias", "work", &too_long]);
    assert_eq!(message, "alias exceeds 64 characters\n");
    let message = scene.fails(&["alias", "work", " "]);
    assert_eq!(message, "alias must not be empty\n");
    assert!(scene.ok(&["list"]).contains("-web tools"), "still there");

    scene.ok(&["alias", "--", "-web tools"]);
    assert!(!scene.ok(&["list"]).contains("-web tools"));
}

#[test]
fn note_is_set_and_cleared() {
    let scene = Scene::new();

    scene.ok(&["note", "work", "- call Zoe; $(id)"]);
    assert!(scene.ok(&["search", "call Zoe"]).contains("work"));

    let message = scene.fails(&["note", "work", &"a".repeat(501)]);
    assert_eq!(message, "notes exceed 500 characters\n");

    scene.ok(&["note", "work"]);
    assert_eq!(scene.ok(&["search", "call Zoe"]), "");
}

#[test]
fn hidden_branches_are_listed_with_all_only() {
    let scene = Scene::new();
    assert_eq!(
        scene.ok(&["branch", "list", "work"]),
        "  feature  local only\n* main  ↑0↓0\n"
    );

    scene.ok(&["branch", "hide", "work", "feature"]);
    assert_eq!(scene.ok(&["branch", "list", "work"]), "* main  ↑0↓0\n");
    assert_eq!(
        scene.ok(&["branch", "list", "work", "--all"]),
        "  feature  local only  hidden\n* main  ↑0↓0\n"
    );

    scene.ok(&["branch", "unhide", "work", "feature"]);
    assert!(scene.ok(&["branch", "list", "work"]).contains("feature"));

    for action in ["hide", "unhide"] {
        let message = scene.fails(&["branch", action, "work", "feautre"]);
        assert!(message.contains("feautre not found"), "{message}");
    }
    let message = scene.fails(&["branch", "list", "absent"]);
    assert!(message.contains("absent"), "{message}");
}

#[test]
fn branch_switch_checks_out_the_branch() {
    let scene = Scene::new();

    let printed = scene.ok(&["branch", "switch", "work", "feature"]);

    let folder = scene.work.display();
    assert_eq!(printed, format!("on branch feature: {folder}\n"));
    assert_eq!(scene.head(), "feature");
    let message = scene.fails(&["branch", "switch", "work", "absent"]);
    assert!(message.contains("branch absent not found"), "{message}");
    let message = scene.fails(&["branch", "switch", "work", "--", "--detach"]);
    assert!(message.contains("not a usable branch name"), "{message}");
    assert_eq!(scene.head(), "feature");
}

#[test]
fn branch_switch_leaves_uncommitted_changes_untouched() {
    let scene = Scene::new();
    fs::write(scene.work.join("a"), "not committed").expect("write");

    let message = scene.fails(&["branch", "switch", "work", "feature"]);

    assert!(
        message.contains("uncommitted changes to tracked files"),
        "{message}"
    );
    let text = fs::read_to_string(scene.work.join("a")).expect("read");
    assert_eq!(text, "not committed");
    assert_eq!(scene.head(), "main");
    assert_eq!(git(&scene.work, &["stash", "list"]), "");
}

#[test]
fn push_and_pull_move_commits_of_the_current_branch() {
    let scene = Scene::new();
    let mine = scene.commit("mine");

    let printed = scene.ok(&["push", "work"]);
    assert!(printed.contains("main -> main"), "{printed}");
    assert!(printed.contains("pushed main: "), "{printed}");
    assert_eq!(scene.remote_tip("main"), mine);

    git(&scene.work, &["reset", "-q", "--hard", "HEAD~1"]);
    let printed = scene.ok(&["pull", "work"]);
    assert!(printed.contains("pulled main: "), "{printed}");
    assert_eq!(git(&scene.work, &["rev-parse", "HEAD"]), mine);

    scene.ok(&["push", "work", "--branch", "feature"]);
    assert_eq!(
        scene.remote_tip("feature"),
        git(&scene.work, &["rev-parse", "feature"])
    );
    let message = scene.fails(&["pull", "work", "--branch", "feature"]);
    assert!(message.contains("feature is not checked out"), "{message}");
    let message = scene.fails(&["push", "work", "--branch", "absent"]);
    assert!(message.contains("no local branch absent"), "{message}");
}

#[test]
fn rejected_push_and_pull_print_what_git_says_and_change_nothing() {
    let scene = Scene::new();
    let theirs = scene.commit("theirs");
    git(&scene.work, &["push", "-q", "origin", "main"]);
    git(&scene.work, &["reset", "-q", "--hard", "HEAD~1"]);
    git(&scene.work, &["config", "pull.ff", "only"]);
    let mine = scene.commit("mine");

    let message = scene.fails(&["push", "work"]);
    assert!(message.starts_with("push failed:\n"), "{message}");
    assert!(message.contains("[rejected]"), "{message}");
    assert!(!message.contains("PATH"), "misleading: {message}");
    assert_eq!(scene.remote_tip("main"), theirs);

    let message = scene.fails(&["pull", "work"]);
    assert!(message.starts_with("pull failed:\n"), "{message}");
    assert_eq!(git(&scene.work, &["rev-parse", "HEAD"]), mine);

    let forced = scene.fails(&["push", "work", "--branch=+main"]);
    assert!(forced.contains("not a usable branch name"), "{forced}");
    assert_eq!(scene.remote_tip("main"), theirs);
}

/// As a service that `launchd` has started: nearly nothing on the `PATH` and no terminal.
#[test]
fn push_from_a_bare_environment_fails_with_the_reason_and_a_hint() {
    let scene = Scene::new();
    let before = scene.remote_tip("main");
    scene.commit("mine");
    scene.ok(&["serve", "--stop"]);
    let push = || {
        let mut command = scene.home.command(&["push", "work"]);
        command
            .env("PATH", "/usr/bin:/bin")
            .env_remove("SSH_AUTH_SOCK");
        // Stands in for `ssh`, which asks on the terminal for passphrases and unknown hosts.
        command.env("GIT_SSH_COMMAND", scene.home.path().join("ssh.sh"));
        let output = common::output(command);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    let ask = "read -r answer </dev/tty && exit 0";
    write_script(
        &scene.home.path().join("ssh.sh"),
        &format!("#!/bin/sh\n{ask}\necho 'Permission denied (publickey).' >&2\nexit 255\n"),
    );

    let hook = scene.work.join(".git/hooks/pre-push");
    write_script(&hook, &format!("#!/bin/sh\n{ask}\nworkpot-no-such-tool\n"));
    let message = push();
    assert!(message.contains("workpot-no-such-tool"), "{message}");
    assert!(message.contains("hint: git ran in the workpot service"));
    assert_eq!(scene.remote_tip("main"), before);

    fs::remove_file(&hook).expect("rm");
    let remote = "ssh://git@git.example.com/sample.git";
    git(&scene.work, &["remote", "set-url", "origin", remote]);
    let message = push();
    assert!(
        message.contains("Permission denied (publickey)"),
        "{message}"
    );
    assert!(message.contains("hint: git ran in the workpot service"));
}

#[test]
fn passwords_of_a_remote_stay_out_of_the_output_and_the_log() {
    let scene = Scene::new();
    // Refuses connections, and git names the URL in some of its messages.
    let remote = "https://me:s3cret@127.0.0.1:1/sample.git";
    git(&scene.work, &["remote", "set-url", "origin", remote]);
    write_script(
        &scene.work.join(".git/hooks/pre-push"),
        "#!/bin/sh\necho \"pushing to $2\"\nexit 1\n",
    );

    let push = scene.fails(&["push", "work"]);
    let pull = scene.fails(&["pull", "work"]);

    let log = scene.home.service_log();
    assert!(log.contains("repos.push failed"), "{log}");
    for text in [push, pull, log] {
        assert!(!text.contains("s3cret"), "{text}");
    }
}
