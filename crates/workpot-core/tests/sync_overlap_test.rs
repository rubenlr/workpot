#![allow(clippy::disallowed_methods)]

//! What the user does while a sync, a clone or a push of the same process runs.

mod common;

use common::{
    CloneEnv, FakeRemoteApi, clone_env, git_in, listing_for, make_bare, set_policy, sync_and_prune,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::domain::config::{ClonePolicy, GitProtocol, RemoteSource};
use workpot_core::infra::remote_provider::{RemoteApi, RemoteError, RemoteRepoInfo, Wanted};
use workpot_core::services::remote_prune;
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::{ConvertResult, ConvertTarget};
use workpot_core::{AppContext, RepoTurn, SyncDirection, run_repo_sync};

const HANG: Duration = Duration::from_secs(20);

type Reaction = Box<dyn Fn(&AppContext) + Send + Sync>;

/// Lets the user act at the moment when the sync asks the host about a repo or a source.
struct UserActs {
    api: Arc<FakeRemoteApi>,
    ctx: OnceLock<Arc<AppContext>>,
    on_list: Option<Reaction>,
    on_exists: Option<Reaction>,
}

impl UserActs {
    fn react(&self, reaction: Option<&Reaction>) {
        if let Some(reaction) = reaction {
            reaction(self.ctx.get().expect("context"));
        }
    }
}

impl RemoteApi for UserActs {
    fn list_repos(
        &self,
        source: &RemoteSource,
        wanted: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
        self.react(self.on_list.as_ref());
        self.api.list_repos(source, wanted)
    }

    fn repo_exists(
        &self,
        source: &RemoteSource,
        full_path: &str,
        wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError> {
        self.react(self.on_exists.as_ref());
        self.api.repo_exists(source, full_path, wanted)
    }

    fn cli_git_protocol(&self, source: &RemoteSource) -> Option<GitProtocol> {
        self.api.cli_git_protocol(source)
    }
}

/// The catalog of `env`, opened again with a user who acts during a sync.
fn with_user(
    env: &CloneEnv,
    on_list: Option<Reaction>,
    on_exists: Option<Reaction>,
) -> Arc<AppContext> {
    let acts = Arc::new(UserActs {
        api: Arc::clone(&env.api),
        ctx: OnceLock::new(),
        on_list,
        on_exists,
    });
    let ctx = AppContext::open_with_paths(
        env.dir.path().join("config.toml"),
        env.dir.path().join("workpot.db"),
    )
    .expect("open")
    .with_remote_api(acts.clone());
    let ctx = Arc::new(ctx);
    assert!(acts.ctx.set(Arc::clone(&ctx)).is_ok());
    ctx
}

/// `web` is cloned and gone upstream.
fn env_with_a_prunable_clone() -> (CloneEnv, PathBuf) {
    let env = clone_env(&["api", "web"]);
    let web = env.ctx.clone_remote("web").expect("clone").local_path;
    env.api
        .set_listing(Ok(listing_for(&["api"], &env.bares[..1])));
    env.api
        .missing
        .lock()
        .expect("missing")
        .insert("acme/platform/web".into());
    (env, web)
}

#[test]
fn clone_is_kept_when_the_user_changes_the_source_right_before_its_deletion() {
    let keep: [fn(&AppContext); 3] = [
        |ctx| {
            let patch = RemotePatch {
                include_archived: Some(false),
                ..RemotePatch::default()
            };
            ctx.remotes_set("acme", patch).expect("set");
        },
        // An edit of the file, which a running sync does not follow otherwise.
        |ctx| {
            let text = fs::read_to_string(ctx.config_path()).expect("read");
            let edited = text.replace("include_archived = true", "include_archived = false");
            assert_ne!(edited, text);
            fs::write(ctx.config_path(), edited).expect("write");
            ctx.reload_config().expect("reload");
        },
        |ctx| ctx.remotes_remove("acme").expect("remove"),
    ];
    for change in keep {
        let (env, web) = env_with_a_prunable_clone();
        let ctx = with_user(&env, None, Some(Box::new(change)));

        let summary = sync_and_prune(&ctx);

        assert_eq!(summary.pruned, 0);
        assert!(web.join(".git").is_dir(), "deleted");
    }

    let (env, web) = env_with_a_prunable_clone();
    let ctx = with_user(&env, None, None);
    assert_eq!(sync_and_prune(&ctx).pruned, 1);
    assert!(!web.exists(), "without a change it is pruned");
}

#[test]
fn clone_is_kept_when_the_user_removes_it_from_the_catalog_right_before_its_deletion() {
    let (env, web) = env_with_a_prunable_clone();
    let removed = web.clone();
    let remove: Reaction = Box::new(move |ctx| ctx.remove_repo(&removed).expect("remove"));
    let ctx = with_user(&env, None, Some(remove));

    let summary = sync_and_prune(&ctx);

    assert_eq!(summary.pruned, 0);
    assert!(web.join(".git").is_dir(), "deleted");
}

/// Otherwise it could delete a repo that is just being converted.
#[test]
fn no_scan_runs_while_a_clone_is_deleted() {
    let (env, web) = env_with_a_prunable_clone();
    env.ctx.run_remote_catalog_sync(true).expect("mark as gone");
    let config = env.ctx.config_snapshot().expect("config");
    let source = config.remote("acme").expect("source");
    let scan_ended = AtomicBool::new(false);

    thread::scope(|scope| {
        let report = remote_prune::prune_source(env.ctx.db(), env.api.as_ref(), source, &|| {
            scope.spawn(|| {
                env.ctx.run_local_catalog_sync().expect("sync");
                scan_ended.store(true, Ordering::SeqCst);
            });
            thread::sleep(Duration::from_millis(300));
            assert!(!scan_ended.load(Ordering::SeqCst), "did not wait");
            true
        });
        let report = report.expect("report");
        assert_eq!(report.deleted, [web.display().to_string()]);
    });
    assert!(!web.exists());
}

/// Otherwise it could delete a clone in the middle of a pull or a branch switch.
#[test]
fn clone_is_not_deleted_while_somebody_works_on_it() {
    let (env, web) = env_with_a_prunable_clone();
    let sync = || sync_and_prune(&env.ctx).pruned;

    let turn = RepoTurn::wait(&web);
    assert_eq!(sync(), 0);
    assert!(web.join(".git").is_dir(), "deleted");

    drop(turn);
    assert_eq!(sync(), 1);
    assert!(!web.exists());
}

#[test]
fn nothing_is_cloned_when_the_user_changes_the_source_during_the_listing() {
    let env = clone_env(&["api", "web"]);
    set_policy(&env, ClonePolicy::Auto);
    let to_manual: Reaction = Box::new(|ctx| {
        let patch = RemotePatch {
            clone_policy: Some(ClonePolicy::Manual),
            ..RemotePatch::default()
        };
        ctx.remotes_set("acme", patch).expect("set");
    });

    let changed = with_user(&env, Some(to_manual), None);
    let summary = changed.run_remote_catalog_sync(true).expect("sync");

    assert_eq!((summary.cloned, summary.errors), (0, 0));
    assert!(!env.clone_root.join("api").exists());
}

/// A scan can find the folder while git still fills it, and it can be the last one allowed.
#[test]
fn clone_that_a_sync_has_cataloged_already_is_kept() {
    let env = clone_env(&["api", "web"]);
    env.ctx.config_mut().expect("config").limits.max_repos = 1;
    fs::create_dir_all(&env.clone_root).expect("clone root");
    let api = env
        .clone_root
        .canonicalize()
        .expect("canonical")
        .join("api");
    env.ctx
        .db()
        .with_write(|conn| {
            conn.execute(
                "INSERT INTO locations (path, name, registered_at, source, git_common_dir)
                 VALUES (?1, 'api', 0, 'scan', '')",
                [api.display().to_string()],
            )?;
            Ok(())
        })
        .expect("scan row");

    let cloned = env.ctx.clone_remote("api").expect("clone");

    assert_eq!(cloned.local_path, api);
    assert!(api.join(".git").is_dir());
    let names: Vec<String> = env
        .ctx
        .list_repos()
        .expect("list")
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert_eq!(names, ["api"]);
}

#[test]
fn repos_keep_their_tags_when_they_are_converted_while_syncs_run() {
    const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];
    let dir = tempfile::tempdir().expect("tempdir");
    let bare = make_bare(dir.path(), "upstream");
    let root = dir.path().join("code");
    fs::create_dir(&root).expect("mkdir");
    let root = root.canonicalize().expect("canonical");
    for name in NAMES {
        git_in(&root, &["clone", "-q", &bare.display().to_string(), name]);
    }
    let ctx = AppContext::open_with_paths(
        dir.path().join("config.toml"),
        dir.path().join("workpot.db"),
    )
    .expect("open");
    ctx.roots_add(&root).expect("add root");
    for name in NAMES {
        let key = root.join(name).display().to_string();
        ctx.add_tag(&key, name).expect("tag");
    }
    let done = AtomicBool::new(false);

    let tags: Vec<Result<Vec<String>, String>> = thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                ctx.run_local_catalog_sync().expect("sync");
                ctx.refresh_all_git_state().expect("refresh");
            }
        });
        let convert =
            |name: &&str| match ctx.convert_repo(&root.join(name), ConvertTarget::Bare, false) {
                Ok(ConvertResult::Converted { to, .. }) => ctx
                    .list_tags_for_repo(&to.display().to_string())
                    .map_err(|e| e.to_string()),
                other => Err(format!("{other:?}")),
            };
        let tags = NAMES.iter().map(convert).collect();
        done.store(true, Ordering::Relaxed);
        tags
    });

    assert_eq!(tags, NAMES.map(|name| Ok(vec![name.to_string()])));
}

#[test]
fn config_write_finishes_during_a_push() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("sample");
    // A push needs a branch that exists.
    common::git_in(dir.path(), &["init", "-q", "-b", "main", "sample"]);
    common::git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
    let (pushing, open) = (dir.path().join("pushing"), dir.path().join("open"));
    let script = dir.path().join("push.sh");
    fs::write(
        &script,
        format!(
            "touch '{}'\nwhile [ ! -e '{}' ]; do sleep 0.02; done\n",
            pushing.display(),
            open.display()
        ),
    )
    .expect("script");
    let config = dir.path().join("config.toml");
    fs::write(
        &config,
        format!(
            "excludes = [\"**/old/**\"]\npush_cmd = \"/bin/sh {} {{path}} {{branch}}\"\n",
            script.display()
        ),
    )
    .expect("config");
    let ctx =
        Arc::new(AppContext::open_with_paths(config, dir.path().join("workpot.db")).expect("open"));
    let key = ctx.register_manual(&repo).expect("register").path;

    let pusher = Arc::clone(&ctx);
    let push = thread::spawn(move || {
        run_repo_sync(
            &pusher,
            &key.display().to_string(),
            "main",
            SyncDirection::Push,
        )
        .is_ok()
    });
    wait_for(&pushing);
    let (written, wait_for_write) = mpsc::channel();
    let writer = Arc::clone(&ctx);
    thread::spawn(move || written.send(writer.excludes_remove("**/old/**").is_ok()));
    let write = wait_for_write.recv_timeout(HANG);
    fs::write(&open, "").expect("open the gate");

    assert_eq!(write, Ok(true), "the write waited for the push");
    assert!(push.join().expect("push"));
}

fn wait_for(file: &Path) {
    let deadline = Instant::now() + HANG;
    while !file.exists() {
        assert!(Instant::now() < deadline, "{} is missing", file.display());
        thread::sleep(Duration::from_millis(5));
    }
}
