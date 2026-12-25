#![allow(clippy::disallowed_methods)]

//! Edits of `config.toml` while the service runs. What counts as an edit, and what a change leaves
//! in the file, is covered by `config_edit_test.rs` of the core.

mod common;

use common::{HANG, Service, Workspace, git_repo};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::domain::Config;
use workpot_service::protocol::{Event, error_code, event, problem_code};
use workpot_service::{Client, ClientError, EventStream};

/// No sync on its own, and no fetch.
const QUIET: &str = "fetch = \"\"\n[service]\nfull_sync_minutes = 0\n";

struct Scene {
    workspace: Workspace,
    service: Service,
}

impl Scene {
    fn new(config: &str) -> Self {
        let workspace = Workspace::new();
        fs::write(workspace.path("config.toml"), config).expect("config");
        let service = workspace.start();
        Self { workspace, service }
    }

    fn file(&self) -> PathBuf {
        self.workspace.path("config.toml")
    }

    /// As editors do that write into the file.
    fn edit(&self, text: &str) {
        fs::write(self.file(), text).expect("write");
    }

    fn client(&self) -> Client {
        self.service.client()
    }

    fn subscribe(&self) -> EventStream {
        self.client().subscribe().expect("subscribe")
    }

    fn config(&self) -> Config {
        self.client().config().expect("config")
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.workspace.path(name);
        fs::create_dir_all(&path).expect("mkdir");
        path.canonicalize().expect("canonical")
    }

    fn config_problem(&self) -> Option<String> {
        let status = self.client().status(HANG).expect("status");
        let mut problems = status.problems.into_iter();
        let problem = problems.find(|problem| problem.code == problem_code::CONFIG_INVALID);
        problem.map(|problem| problem.message)
    }

    fn wait_for_max_pinned(&self, expected: u32) {
        wait_for("the edit", || self.config().max_pinned == expected);
    }
}

fn wait_for(what: &str, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !is_so() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

/// As most editors and Workpot itself do.
fn replace(file: &Path, text: &str) {
    let draft = file.with_extension("draft");
    fs::write(&draft, text).expect("write");
    fs::rename(draft, file).expect("rename");
}

fn next(stream: &mut EventStream) -> Event {
    stream.next_event(HANG).expect("event")
}

fn config_with(max_pinned: u32) -> String {
    format!("watch_roots = []\nmax_pinned = {max_pinned}\n{QUIET}")
}

#[test]
fn valid_edit_is_in_use_without_a_restart() {
    let scene = Scene::new(&config_with(5));
    let mut stream = scene.subscribe();
    assert_eq!(scene.config().max_pinned, 5);

    scene.edit(&config_with(6));
    assert_eq!(next(&mut stream).event, event::CONFIG_CHANGED);
    assert_eq!(scene.config().max_pinned, 6);

    // The file is another one each time.
    for max_pinned in 7..9 {
        replace(&scene.file(), &config_with(max_pinned));
        assert_eq!(next(&mut stream).event, event::CONFIG_CHANGED);
        assert_eq!(scene.config().max_pinned, max_pinned);
    }
    assert_eq!(scene.config_problem(), None);
}

#[test]
fn file_elsewhere_behind_a_link_is_watched_as_well() {
    let workspace = Workspace::new();
    let dotfiles = workspace.path("dotfiles");
    fs::create_dir(&dotfiles).expect("mkdir");
    let target = dotfiles.join("workpot.toml");
    fs::write(&target, config_with(5)).expect("config");
    fs::remove_file(workspace.path("config.toml")).expect("remove");
    symlink(&target, workspace.path("config.toml")).expect("link");
    let service = workspace.start();
    let scene = Scene { workspace, service };

    replace(&target, &config_with(6));
    scene.wait_for_max_pinned(6);

    let root = scene.folder("code");
    scene.client().add_root(&root).expect("add");
    assert!(scene.file().is_symlink());
    let text = fs::read_to_string(&target).expect("read");
    assert!(text.contains(root.to_str().expect("utf8")), "{text}");

    // The link itself can lead somewhere else, too.
    let other = scene.folder("other").join("workpot.toml");
    fs::write(&other, config_with(7)).expect("write");
    fs::remove_file(scene.file()).expect("remove");
    symlink(&other, scene.file()).expect("link");
    scene.wait_for_max_pinned(7);
    replace(&other, &config_with(8));
    scene.wait_for_max_pinned(8);

    // As `git stash` does for a moment. The regular look would come too late.
    fs::remove_file(&other).expect("remove");
    wait_for("the problem", || scene.config_problem().is_some());
    fs::write(&other, config_with(9)).expect("write");
    scene.wait_for_max_pinned(9);
}

#[test]
fn broken_edit_keeps_the_values_from_before_until_it_is_fixed() {
    let scene = Scene::new(&config_with(5));
    let mut stream = scene.subscribe();
    let root = scene.folder("code");
    let broken = format!("max_pinned = \"hunter2\"\n{QUIET}");

    scene.edit(&broken);

    assert_eq!(next(&mut stream).event, event::CONFIG_INVALID);
    assert_eq!(scene.config().max_pinned, 5);
    let problem = scene.config_problem().expect("a problem");
    assert!(problem.contains("line 1: "), "{problem}");
    assert!(!problem.contains("hunter2"), "{problem}");
    let refused = scene.client().add_root(&root).expect_err("cannot be saved");
    let ClientError::Service(error) = refused else {
        panic!("{refused}");
    };
    assert_eq!(error.code, error_code::INVALID_CONFIG);
    assert!(!error.message.contains("hunter2"), "{}", error.message);
    assert_eq!(fs::read_to_string(scene.file()).expect("read"), broken);

    scene.edit(&config_with(6));
    // `roots.add` is a sync as well, and that one ended before it could do anything.
    let fixed = std::iter::repeat_with(|| next(&mut stream).event)
        .find(|event| !event.starts_with("sync."))
        .expect("endless");
    assert_eq!(fixed, event::CONFIG_CHANGED);
    assert_eq!(scene.config().max_pinned, 6);
    assert_eq!(scene.config_problem(), None);
    scene.client().add_root(&root).expect("add");
}

#[test]
fn file_that_is_gone_or_empty_changes_nothing() {
    let scene = Scene::new(&config_with(5));
    fs::remove_file(scene.file()).expect("remove");
    wait_for("the problem", || scene.config_problem().is_some());
    let problem = scene.config_problem().expect("a problem");
    assert!(problem.contains("missing"), "{problem}");
    assert_eq!(scene.config().max_pinned, 5);
    assert!(!scene.file().exists(), "whoever deleted it may want that");

    scene.edit("");
    wait_for("the other problem", || {
        scene.config_problem().is_some_and(|p| p.contains("empty"))
    });
    assert_eq!(scene.config().max_pinned, 5);

    scene.edit(&config_with(5));
    wait_for("the end of it", || scene.config_problem().is_none());
}

/// Right after each other, so nobody has noticed the edit yet.
#[test]
fn edit_followed_by_a_command_keeps_both() {
    let scene = Scene::new(&config_with(5));
    let root = scene.folder("code");

    scene.edit(&format!("# by hand\n{}", config_with(9)));
    scene.client().add_root(&root).expect("add");

    assert_eq!(scene.config().max_pinned, 9);
    assert_eq!(scene.client().list_roots().expect("roots"), [root]);
    let on_disk = fs::read_to_string(scene.file()).expect("read");
    assert!(on_disk.starts_with("# by hand\n"), "{on_disk}");
    let stored = scene.workspace.open_state().config_snapshot();
    assert_eq!(stored.expect("config"), scene.config());
}

/// Two requests for the same sync share one, but only when both know the same configuration.
#[test]
fn sync_right_after_an_edit_does_not_join_one_that_does_not_know_it() {
    let scene = Scene::new("");
    let old = scene.folder("old");
    let new = scene.folder("new");
    git_repo(&old.join("api"));
    git_repo(&new.join("web"));
    let started = scene.workspace.path("started");
    let go = scene.workspace.path("go");
    let script = scene.workspace.path("fetch.sh");
    let wait = format!(
        "touch {}\nwhile [ ! -e {} ]; do sleep 0.02; done\n",
        started.display(),
        go.display()
    );
    fs::write(&script, wait).expect("script");
    let config = |roots: &[&Path]| {
        let script = script.display();
        format!("watch_roots = {roots:?}\nfetch = \"/bin/sh {script} {{path}}\"\n")
    };
    let roots = || scene.client().list_roots().expect("roots").len();
    scene.edit(&config(&[&old]));
    wait_for("the first edit", || roots() == 1);

    thread::scope(|scope| {
        let first = scope.spawn(|| scene.client().sync_local().expect("sync"));
        wait_for("the first sync", || started.exists());
        scene.edit(&config(&[&old, &new]));
        let second = scope.spawn(|| scene.client().sync_local().expect("sync"));
        // Only the second request can know the edit this soon, or it is known already.
        wait_for("the second edit", || roots() == 2);
        fs::write(&go, "").expect("go");
        first.join().expect("first");
        second.join().expect("second");
    });
    assert_eq!(scene.client().list_repos().expect("list").len(), 2);
}

#[test]
fn change_through_the_service_is_told_once() {
    let scene = Scene::new(&config_with(5));
    let mut stream = scene.subscribe();
    let root = scene.folder("code");
    scene.client().add_root(&root).expect("add");
    scene.client().remove_root(&root, false).expect("remove");
    // The next look at the file is over once this has arrived.
    replace(&scene.file(), &config_with(6));
    scene.wait_for_max_pinned(6);
    scene.client().sync_remote().expect("no remotes");

    let mut changes = 0;
    loop {
        let event = next(&mut stream);
        match event.event.as_str() {
            event::CONFIG_CHANGED => changes += 1,
            event::SYNC_FINISHED if event.scope.as_deref() == Some("remote") => break,
            event::SYNC_STARTED | event::SYNC_FINISHED => {}
            other => panic!("{other}"),
        }
    }
    assert_eq!(changes, 3);
}

/// Whoever deletes a line by mistake can still put it back.
#[test]
fn repos_of_a_root_that_an_edit_removes_stay_until_the_next_sync() {
    let scene = Scene::new(&config_with(5));
    let root = scene.folder("code");
    let repo = root.join("api");
    git_repo(&repo);
    scene.client().add_root(&root).expect("add");
    let repo_text = repo.to_str().expect("utf8");
    scene.client().add_tag(repo_text, "work").expect("tag");
    let with_root = fs::read_to_string(scene.file()).expect("read");

    scene.edit(&config_with(6));
    scene.wait_for_max_pinned(6);
    assert_eq!(scene.client().list_repos().expect("list").len(), 1);

    scene.edit(&with_root);
    scene.wait_for_max_pinned(5);
    scene.client().sync_local().expect("sync");
    let tags = scene.client().list_tags(repo_text).expect("tags");
    assert_eq!(tags, ["work"]);

    scene.edit(&config_with(6));
    // Knows the edit, whether or not the service has noticed it.
    scene.client().sync_local().expect("sync");
    assert_eq!(scene.client().list_repos().expect("list").len(), 0);
}
