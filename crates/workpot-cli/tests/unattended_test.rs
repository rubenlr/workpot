//! What the service runs without anybody who could answer a question: `ssh`, `gh` and `glab`.
//! Programs of these names stand in for the real ones and note how they were started.

mod common;

use common::Home;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write_script(path: &Path, script: &str) {
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, format!("#!/bin/sh\n{script}\n")).expect("script");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("chmod");
}

struct Scene {
    home: Home,
    calls: PathBuf,
}

impl Scene {
    fn new() -> Self {
        let home = Home::new();
        let calls = home.path().join("calls");
        let note = |name: &str| {
            format!(
                "echo \"{name} $* prompt=$GIT_TERMINAL_PROMPT window=$GCM_INTERACTIVE\" >> '{}'",
                calls.display()
            )
        };
        let programs = home.path().join("bin");
        write_script(&programs.join("ssh"), &(note("ssh") + "\nexit 1"));
        write_script(&programs.join("my-ssh"), &(note("my-ssh") + "\nexit 1"));
        let project = r#"{"path_with_namespace":"acme/api","path":"api","ssh_url_to_repo":"ssh://git@git.example.com/acme/api.git"}"#;
        let glab = format!(
            "case \"$*\" in\n*git_protocol*) echo ssh ;;\n*groups/*) echo '[{project}]' ;;\n*) exit 1 ;;\nesac\nif read -r answer; then echo 'has input' >> '{}'; fi",
            calls.display()
        );
        write_script(&programs.join("glab"), &glab);
        Self { home, calls }
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.home.path().join(name);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }

    /// Runs `workpot`, which starts a service with the same environment.
    fn workpot(&self, args: &[&str]) {
        let programs = self.home.path().join("bin");
        let path = std::env::var("PATH").expect("PATH");
        let mut command = self.home.command(args);
        command
            .env("PATH", format!("{}:{path}", programs.display()))
            .env("WORKPOT_CLI_DIR", &programs)
            .env_remove("GIT_SSH")
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("GIT_CONFIG_GLOBAL");
        let output = common::output(command);
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    fn calls(&self) -> String {
        fs::read_to_string(&self.calls).unwrap_or_default()
    }

    fn add_repo_with_ssh_remote(&self) {
        let repo = self.home.path().join("api");
        let git = |args: &[&str]| {
            let mut command = Command::new("git");
            workpot_core::infra::git::prepare_git_command(&mut command, "git");
            let status = command.args(args).current_dir(self.home.path()).status();
            assert!(status.expect("git").success(), "{args:?}");
        };
        let path = repo.to_str().expect("utf8");
        git(&["init", "-q", path]);
        let url = "ssh://git@git.example.com/acme/api.git";
        git(&["-C", path, "remote", "add", "origin", url]);
        self.workpot(&["repo", "add", path]);
    }

    /// Makes a sync clone `acme/api`.
    fn configure_auto_clone(&self) {
        let config = format!(
            "[[remotes]]\nname = \"acme\"\nprovider = \"gitlab\"\npath = \"acme\"\nclone_root = \"{}\"\nclone_policy = \"auto\"\n",
            self.home.path().join("clones").display()
        );
        self.write(".config/workpot/config.toml", &config);
    }
}

const BATCH: &str = "ssh -o BatchMode=yes";

#[test]
fn fetch_asks_nothing_and_opens_no_window() {
    let scene = Scene::new();
    scene.write(".config/workpot/config.toml", "");
    scene.add_repo_with_ssh_remote();

    scene.workpot(&["sync", "local"]);

    let calls = scene.calls();
    assert!(calls.starts_with(BATCH), "{calls}");
    assert!(calls.contains("prompt=0 window=never"), "{calls}");
}

#[test]
fn fetch_uses_the_ssh_command_of_the_user_as_it_is() {
    let scene = Scene::new();
    scene.write(".config/workpot/config.toml", "");
    scene.write(".gitconfig", "[core]\n\tsshCommand = my-ssh -i key\n");
    scene.add_repo_with_ssh_remote();

    scene.workpot(&["sync", "local"]);

    let calls = scene.calls();
    assert!(calls.starts_with("my-ssh -i key"), "{calls}");
    assert!(!calls.contains("BatchMode"), "{calls}");
}

#[test]
fn automatic_clone_asks_nothing_and_neither_does_the_listing() {
    let scene = Scene::new();
    scene.configure_auto_clone();

    scene.workpot(&["sync", "remote"]);

    let calls = scene.calls();
    assert!(calls.starts_with(BATCH), "{calls}");
    assert!(calls.contains("prompt=0 window=never"), "{calls}");
    assert!(!calls.contains("has input"), "{calls}");
}

/// The usual way to have one key for work and another one for the rest.
#[test]
fn automatic_clone_respects_an_ssh_command_for_its_folder_only() {
    let scene = Scene::new();
    scene.configure_auto_clone();
    // Git compares real paths, and `/tmp` is a link on macOS.
    let home = scene.home.path().canonicalize().expect("path");
    let include = format!(
        "[includeIf \"gitdir:{}/clones/\"]\n\tpath = work.gitconfig\n",
        home.display()
    );
    scene.write(".gitconfig", &include);
    scene.write(
        "work.gitconfig",
        "[core]\n\tsshCommand = my-ssh -i work-key\n",
    );

    scene.workpot(&["sync", "remote"]);

    let calls = scene.calls();
    assert!(calls.starts_with("my-ssh -i work-key"), "{calls}");
}
