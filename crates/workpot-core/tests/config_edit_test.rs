#![allow(clippy::disallowed_methods)]

//! People edit `config.toml` while Workpot runs, and Workpot changes it as well.

mod common;

use common::{clone_env, git_in, set_policy};
use std::fs::{self, Permissions};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use workpot_core::domain::Change;
use workpot_core::domain::config::ClonePolicy;
use workpot_core::services::remotes::RemotePatch;
use workpot_core::{AppState, WorkpotError};

struct Scene {
    directory: tempfile::TempDir,
    state: AppState,
    told: Mutex<Receiver<Change>>,
}

impl Scene {
    fn new(config: &str) -> Self {
        let directory = tempfile::tempdir().expect("tempdir");
        fs::write(directory.path().join("config.toml"), config).expect("config");
        Self::open(directory)
    }

    fn open(directory: tempfile::TempDir) -> Self {
        let (sender, told) = mpsc::channel();
        let state = open(directory.path())
            .expect("state")
            .with_change_listener(Arc::new(move |change| {
                sender.send(change).expect("test is listening");
            }));
        Self {
            directory,
            state,
            told: Mutex::new(told),
        }
    }

    fn folder(&self, name: &str) -> PathBuf {
        let path = self.directory.path().join(name);
        fs::create_dir_all(&path).expect("mkdir");
        path.canonicalize().expect("canonical")
    }

    fn config(&self) -> PathBuf {
        self.directory.path().join("config.toml")
    }

    fn text(&self) -> String {
        fs::read_to_string(self.config()).expect("read")
    }

    fn edit(&self, text: &str) {
        fs::write(self.config(), text).expect("write");
    }

    fn roots(&self) -> Vec<PathBuf> {
        self.state.roots_list().expect("roots")
    }

    fn told(&self) -> Vec<Change> {
        self.told.lock().expect("told").try_iter().collect()
    }

    /// The reason why the file is not in use now.
    fn broken_by(&self, text: &str) -> String {
        self.edit(text);
        self.state.reload_config().expect_err("cannot be used");
        self.state.config_problem().expect("a problem")
    }
}

fn open(directory: &Path) -> Result<AppState, WorkpotError> {
    AppState::open_with_paths(directory.join("config.toml"), directory.join("w.db"))
}

#[test]
fn value_whose_key_is_missing_is_saved() {
    let scene = Scene::new("# mine\nfetch = \"\"\n");
    let root = scene.folder("code");

    scene.state.roots_add(&root).expect("add");

    let text = scene.text();
    assert!(text.starts_with("# mine\nfetch = \"\"\n"), "{text}");
    assert!(!text.contains("excludes"), "only what has changed: {text}");
    let again = open(scene.directory.path()).expect("state");
    assert_eq!(again.roots_list().expect("roots"), [root]);
}

#[test]
fn edit_that_was_not_taken_up_yet_survives_a_change() {
    let scene = Scene::new("watch_roots = []\nmax_pinned = 5\n");
    let root = scene.folder("code");
    scene.edit("# by hand\nwatch_roots = []\nmax_pinned = 7\n");

    scene.state.roots_add(&root).expect("add");

    assert_eq!(scene.state.config().expect("config").max_pinned, 7);
    assert_eq!(scene.state.config_edits(), 1);
    let text = scene.text();
    assert!(text.starts_with("# by hand\n"), "{text}");
    assert!(text.contains("max_pinned = 7"), "{text}");
    assert_eq!(scene.roots(), [root]);
}

#[test]
fn change_leaves_everything_else_as_it_is() {
    const CONFIG: &str = r#"# top
watch_roots = [
    # work
    "/x/work", # the big one
    # home
    "/x/home",
]
excludes = ["**/a/**", "**/b/**"] # both
unknown = { a = 1 } # kept

[limits] # small
max_repos = 10

[[remotes]]
# first
name = "one"
provider = "gitlab"
path = "acme/platform" # the group
clone_root = "~/one"
later = true
prune_removed = true # from before

[[remotes]]
name = "two"
provider = "github"
path = "acme"
clone_root = "~/two"

[strange]
key = "value"
"#;
    let scene = Scene::new(CONFIG);
    scene.state.excludes_remove("**/a/**").expect("exclude");
    let patch = RemotePatch {
        include_archived: Some(false),
        ..RemotePatch::default()
    };
    scene.state.remotes_set("one", patch).expect("remote");
    scene
        .state
        .roots_remove(Path::new("/x/home"), true)
        .expect("root");

    let text = scene.text();
    for kept in [
        "# top\n",
        "    # work\n    \"/x/work\", # the big one\n",
        "[\"**/b/**\"] # both\n",
        "unknown = { a = 1 } # kept\n",
        "[limits] # small\nmax_repos = 10\n",
        "# first\nname = \"one\"\n",
        "path = \"acme/platform\" # the group\n",
        "later = true\nprune_removed = true # from before\ninclude_archived = false\n",
        "\nname = \"two\"\nprovider = \"github\"\npath = \"acme\"\nclone_root = \"~/two\"\n",
        "[strange]\nkey = \"value\"\n",
    ] {
        assert!(text.contains(kept), "{kept:?} is not in\n{text}");
    }
    assert_eq!(scene.told(), [const { Change::Config }; 3]);
}

#[test]
fn tables_can_be_written_inline() {
    let scene = Scene::new(
        r#"limits = { max_repos = 10 }
remotes = [
    # first
    { name = "one", provider = "github", path = "acme", clone_root = "/x" }, # big
    { name = "two", provider = "github", path = "other", clone_root = "/y" }, # small
    # last
    { name = "three", provider = "github", path = "more", clone_root = "/z" }, # new
]
"#,
    );
    let patch = RemotePatch {
        clone_policy: Some(ClonePolicy::Auto),
        ..RemotePatch::default()
    };
    scene.state.remotes_set("one", patch).expect("remote");

    let again = open(scene.directory.path()).expect("state");
    let config = again.config_snapshot().expect("config");
    assert_eq!(config, scene.state.config_snapshot().expect("config"));
    assert_eq!(config.remotes[0].clone_policy, ClonePolicy::Auto);

    let mut four = config.remotes[1].clone();
    four.name = "four".into();
    four.path = "another".into();
    four.clone_root = "/w".into();
    scene.state.remotes_add(four).expect("add");
    scene.state.remotes_remove("two").expect("remove");
    let text = scene.text();
    for kept in [
        "[\n    # first\n    { name = \"one\", ",
        " }, # big\n    # last\n    { name = \"three\", ",
        " }, # new\n    {",
        "name = \"four\"",
    ] {
        assert!(text.contains(kept), "{kept:?} is not in\n{text}");
    }
    let again = open(scene.directory.path()).expect("state");
    let names = again.config_snapshot().expect("config").remotes;
    let names: Vec<_> = names.into_iter().map(|source| source.name).collect();
    assert_eq!(names, ["one", "three", "four"]);
    assert_eq!(config.limits.max_repos, 10);
}

#[test]
fn permissions_and_a_link_survive_a_change() {
    let directory = tempfile::tempdir().expect("tempdir");
    let dotfiles = directory.path().join("dotfiles");
    fs::create_dir(&dotfiles).expect("mkdir");
    let target = dotfiles.join("workpot.toml");
    fs::write(&target, "watch_roots = []\n").expect("config");
    fs::set_permissions(&target, Permissions::from_mode(0o640)).expect("chmod");
    symlink(&target, directory.path().join("config.toml")).expect("link");
    let scene = Scene::open(directory);

    let root = scene.folder("code");
    scene.state.roots_add(&root).expect("add");

    let metadata = fs::symlink_metadata(scene.config()).expect("metadata");
    assert!(metadata.is_symlink());
    let text = fs::read_to_string(&target).expect("read");
    assert!(text.contains("code"), "{text}");
    let mode = fs::metadata(&target).expect("metadata").permissions();
    assert_eq!(mode.mode() & 0o777, 0o640);
    assert_eq!(fs::read_dir(&dotfiles).expect("list").count(), 1);
}

#[test]
fn line_ends_and_the_byte_order_mark_survive_a_change() {
    let scene = Scene::new("\u{feff}# note\r\nmax_pinned = 7\r\nwatch_roots = [\r\n]\r\n");
    scene.state.roots_add(&scene.folder("code")).expect("add");
    let text = scene.text();
    assert!(text.starts_with("\u{feff}# note\r\n"), "{text:?}");
    assert_eq!(text.matches('\n').count(), text.matches("\r\n").count());
    assert_eq!(scene.roots().len(), 1);
}

/// The user has not asked for a sync by opening the panel of the tray app.
#[test]
fn look_at_the_catalog_keeps_repos_whose_root_is_gone() {
    let scene = Scene::new("");
    let repo = scene.folder("code/api");
    git_in(&repo, &["init", "-q", "-b", "main"]);
    scene.state.roots_add(&scene.folder("code")).expect("add");

    scene.edit("watch_roots = []\n");
    scene.state.run_sync_full(false).expect("sync");
    assert_eq!(scene.state.list_repos().expect("list").len(), 1);
    // Neither does one that has never known the root.
    let other = open(scene.directory.path()).expect("state");
    other.run_sync_full(false).expect("sync");
    assert_eq!(scene.state.list_repos().expect("list").len(), 1);

    scene.state.run_sync_full(true).expect("sync");
    assert_eq!(scene.state.list_repos().expect("list").len(), 0);
}

/// The tray app and the service have the same catalog, each with a configuration of its own.
#[test]
fn look_at_the_catalog_knows_what_another_process_has_changed() {
    let tray = Scene::new("");
    let service = open(tray.directory.path()).expect("state");
    let root = tray.folder("code");
    git_in(&tray.folder("code/api"), &["init", "-q", "-b", "main"]);

    service.roots_add(&root).expect("add");
    tray.state.run_sync_full(false).expect("sync");
    assert_eq!(service.list_repos().expect("list").len(), 1);
    assert_eq!(tray.roots(), [root.as_path()]);

    service.roots_remove(&root, false).expect("remove");
    tray.state.run_sync_full(false).expect("sync");
    assert_eq!(service.list_repos().expect("list").len(), 0);
}

#[test]
fn link_that_leads_nowhere_is_not_replaced() {
    let directory = tempfile::tempdir().expect("tempdir");
    let config = directory.path().join("config.toml");
    symlink(directory.path().join("gone.toml"), &config).expect("link");

    let error = open(directory.path()).err().expect("no configuration");

    assert!(error.to_string().contains("missing"), "{error}");
    assert!(fs::symlink_metadata(&config).expect("link").is_symlink());
}

#[test]
fn file_that_only_lost_its_content_is_no_edit() {
    const GOOD: &str = "watch_roots = [\"/x/code\"]\nmax_pinned = 7\n";
    let scene = Scene::new(GOOD);
    for (text, reason) in [
        ("", "empty"),
        ("max_pinned = 7\n", "`watch_roots` is missing"),
        ("# nothing but this\n", "empty"),
        ("watch_roots = [\"/x/co", "line 1: "),
        ("watch_roots = []\nexcludes = [\"a[\"]\n", "glob"),
        (
            "watch_roots = []\n[service]\nactive_days = -1\n",
            "line 3: ",
        ),
        ("watch_roots = []\nfetch = \"git fetch\"\n", "{path}"),
    ] {
        let problem = scene.broken_by(text);
        assert!(problem.contains(reason), "{text:?}: {problem}");
        assert_eq!(scene.roots(), [PathBuf::from("/x/code")], "{text:?}");
        assert_eq!(scene.told(), [Change::ConfigInvalid], "{text:?}");
        // Looking again tells nothing new.
        scene.state.reload_config().expect_err("still");
        assert_eq!(scene.told(), [], "{text:?}");

        let refused = scene.state.roots_add(&scene.folder("new"));
        let error = refused.expect_err("cannot be saved").to_string();
        assert!(error.contains("nothing was changed"), "{error}");
        assert_eq!(scene.text(), text);
    }
    fs::remove_file(scene.config()).expect("remove");
    scene.state.reload_config().expect_err("missing");
    let refused = scene.state.excludes_remove("**/a/**");
    refused.expect_err("nothing to change");
    assert!(!scene.config().exists());
    assert_eq!(scene.told(), [Change::ConfigInvalid]);
    assert_eq!(scene.state.config_edits(), 0);

    scene.edit(GOOD);
    scene.state.reload_config().expect("fixed");
    assert_eq!(scene.state.config_problem(), None);
    assert_eq!(scene.told(), [Change::Config]);

    scene.edit("watch_roots = []\n");
    scene.state.reload_config().expect("on purpose");
    assert_eq!(scene.roots(), [] as [PathBuf; 0]);
}

#[test]
fn own_changes_and_comments_are_no_edits() {
    let scene = Scene::new("watch_roots = []\n");
    scene.state.roots_add(&scene.folder("code")).expect("add");
    assert_eq!(scene.told(), [Change::Config]);

    scene.state.reload_config().expect("reload");
    scene.edit(&format!("# note\n{}", scene.text()));
    scene.state.reload_config().expect("reload");

    assert_eq!(scene.told(), []);
    assert_eq!(scene.state.config_edits(), 0);
}

#[test]
fn problems_hold_nothing_from_the_file() {
    const SECRET: &str = "hunter2";
    let scene = Scene::new("watch_roots = []\n");
    let remote =
        "watch_roots = []\n[[remotes]]\nname = \"a\"\nprovider = \"gitlab\"\nclone_root = \"/x\"\n";
    for text in [
        format!("path = \"https://me:{SECRET}@git.example.com\n"),
        format!("max_pinned = \"https://me:{SECRET}@git.example.com\"\n"),
        format!("max_pinned = \"{SECRET}, expected {SECRET}\"\n"),
        format!("watch_roots = \"{SECRET}\"\n"),
        format!("{remote}path = \"p\"\nclone_policy = \"{SECRET}\"\n"),
        format!("{remote}path = \"p\"\nprotocol = \"`{SECRET}`, expected {SECRET}\"\n"),
        format!("{remote}path = \"https://me:{SECRET}@git.example.com\"\n"),
        format!("{remote}path = \"p\"\nhost = \"https://me:{SECRET}@git.example.com\"\n"),
        format!("excludes = [\"https://me:{SECRET}@git.example.com/[\"]\n"),
        format!("{SECRET} {SECRET}\n"),
    ] {
        let problem = scene.broken_by(&text);
        assert!(!problem.contains(SECRET), "{text}: {problem}");
        fs::write(scene.directory.path().join("other.toml"), &text).expect("write");
        let other = scene.directory.path();
        let error = AppState::open_with_paths(other.join("other.toml"), other.join("o.db"));
        let error = error.err().expect("invalid").to_string();
        assert!(!error.contains(SECRET), "{text}: {error}");
    }
}

/// Never sees the file in between, however slowly it is written.
#[test]
fn file_that_is_being_written_is_not_read_yet() {
    let scene = Scene::new("watch_roots = [\"/x/code\"]\n");
    let config = scene.config();
    let is_done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            for count in 0..10 {
                fs::write(&config, "").expect("empty");
                thread::sleep(Duration::from_millis(10));
                let text = format!("watch_roots = [\"/x/code\", \"/x/{count}\"]\n");
                fs::write(&config, text).expect("fill");
                thread::sleep(Duration::from_millis(10));
            }
            is_done.store(true, Ordering::SeqCst);
        });
        while !is_done.load(Ordering::SeqCst) {
            // May give up when it takes too long, but not with a half of it.
            if scene.state.reload_config().is_err() {
                assert_eq!(scene.state.config_problem(), None);
            }
        }
    });
    scene.state.reload_config().expect("reload");
    assert_eq!(scene.roots()[1], Path::new("/x/9"));
    assert!(!scene.told().contains(&Change::ConfigInvalid));
}

/// Two processes, such as the service and the tray app, do not undo what the other one does.
#[test]
fn changes_from_two_processes_are_all_kept() {
    const CHANGES: usize = 10;
    let globs: Vec<String> = (0..2 * CHANGES).map(|n| format!("\"**/{n}/**\"")).collect();
    let config = format!("watch_roots = []\nexcludes = [{}]\n", globs.join(", "));
    let scene = Scene::new(&config);
    let other = open(scene.directory.path()).expect("state");
    thread::scope(|scope| {
        for (state, first) in [(&scene.state, 0), (&other, CHANGES)] {
            scope.spawn(move || {
                for n in first..first + CHANGES {
                    let glob = format!("**/{n}/**");
                    // Whoever finds the other one writing all the time says so and changes nothing.
                    while let Err(e) = state.excludes_remove(&glob) {
                        assert!(e.to_string().contains("try again"), "{e}");
                    }
                }
            });
        }
    });
    let left = open(scene.directory.path()).expect("state");
    assert_eq!(left.excludes_list().expect("excludes"), [] as [String; 0]);
}

/// Every step of a sync asks for the configuration, so that is the moment to edit the file.
#[test]
fn running_sync_goes_on_with_the_configuration_it_has() {
    let scene = Scene::new("");
    let code = scene.folder("code");
    let repo = scene.folder("code/api");
    git_in(&repo, &["init", "-q", "-b", "main"]);
    let with_root = format!("watch_roots = [\"{}\"]\nfetch = \"\"\n", code.display());
    scene.edit(&with_root);
    scene.state.run_sync_full(true).expect("sync");
    let repos = || scene.state.list_repos().expect("list").len();
    assert_eq!(repos(), 1, "a sync of the user begins with the edit");

    let edits = scene.state.config_edits();
    let asked = AtomicU32::new(0);
    let edit_once = || {
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            scene.edit("watch_roots = []\nfetch = \"\"\n");
            scene.state.reload_config().expect("reload");
        }
        true
    };
    let summary = scene.state.run_background_sync(edits, &edit_once);
    assert_eq!(summary.expect("sync").local.removed, 0);
    assert_eq!(scene.roots(), [] as [PathBuf; 0], "in use for all others");
    assert_eq!(repos(), 1);

    let outdated = scene.state.run_background_sync(edits, &|| true);
    assert!(matches!(outdated, Err(WorkpotError::Cancelled)));
    assert_eq!(repos(), 1);

    let edits = scene.state.config_edits();
    scene
        .state
        .run_background_sync(edits, &|| true)
        .expect("sync");
    assert_eq!(repos(), 0);
}

#[test]
fn running_sync_clones_nothing_more_for_an_edited_source() {
    let env = clone_env(&["api", "web"]);
    set_policy(&env, ClonePolicy::Auto);
    env.ctx
        .config_mut()
        .expect("config")
        .remote_sync_ttl_minutes = 0;
    let config = env.ctx.config_path().to_path_buf();
    let is_edited = Mutex::new(false);
    let edit_once = || {
        let mut is_edited = is_edited.lock().expect("lock");
        if !*is_edited {
            *is_edited = true;
            let text = fs::read_to_string(&config).expect("read");
            let edited = text.replace("\"auto\"", "\"manual\"");
            assert_ne!(edited, text);
            fs::write(&config, edited).expect("write");
            env.ctx.reload_config().expect("reload");
        }
        true
    };

    let summary = env.ctx.run_background_sync(0, &edit_once).expect("sync");

    assert_eq!(summary.remote.cloned, 0);
}

/// The command must win, or the sync would put the repo back that the user has just removed.
#[test]
fn running_sync_knows_what_a_command_changes_after_an_edit() {
    let scene = Scene::new("");
    let code = scene.folder("code");
    for name in ["api", "web"] {
        git_in(
            &scene.folder(&format!("code/{name}")),
            &["init", "-q", "-b", "main"],
        );
    }
    scene.edit(&format!(
        "watch_roots = [\"{}\"]\nfetch = \"\"\n",
        code.display()
    ));
    scene.state.run_sync_full(true).expect("sync");
    let edits = scene.state.config_edits();
    let asked = AtomicU32::new(0);
    let change_once = || {
        if asked.fetch_add(1, Ordering::SeqCst) == 0 {
            scene.edit(&format!("{}max_pinned = 9\n", scene.text()));
            scene.state.reload_config().expect("reload");
            scene.state.remove_repo(&code.join("api")).expect("remove");
        }
        true
    };

    scene
        .state
        .run_background_sync(edits, &change_once)
        .expect("sync");

    let repos = scene.state.list_repos().expect("list");
    let names: Vec<&str> = repos.iter().map(|repo| repo.name.as_str()).collect();
    assert_eq!(names, ["web"]);
}

#[test]
fn start_needs_a_valid_file() {
    let directory = tempfile::tempdir().expect("tempdir");
    let config = directory.path().join("config.toml");
    for (text, reason) in [
        ("watch_roots = [", "line 1: "),
        ("excludes = [\"a[\"]", "glob"),
    ] {
        fs::write(&config, text).expect("write");
        let error = open(directory.path()).err().expect("invalid").to_string();
        assert!(error.contains(reason), "{error}");
    }
}
