//! Branch listing through `AppState::list_branches`, against real temporary git repos.

#![allow(clippy::disallowed_methods)]

use git2::{BranchType, Oid, Repository, RepositoryInitOptions, Signature, Time};
use std::path::{Path, PathBuf};
use workpot_core::{AppState, BranchListItem, BranchTracking, WorkpotError};

/// App state with one repo, `sample`, whose `main` is checked out and has one commit.
struct Env {
    _dir: tempfile::TempDir,
    state: AppState,
    root: PathBuf,
    repo: Repository,
    /// Catalog path of `sample`.
    path: String,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let config_path = dir.path().join("config.toml");
        std::fs::write(&config_path, "watch_roots = []\nexcludes = []\n").expect("config");
        let state =
            AppState::open_with_paths(config_path, dir.path().join("workpot.db")).expect("open");
        let root = dir.path().join("root");
        let repo_path = root.join("sample");
        let repo = init_repo(&repo_path);
        let record = state.register_manual(&repo_path).expect("register");
        Self {
            _dir: dir,
            state,
            root,
            repo,
            path: record.path.display().to_string(),
        }
    }

    /// Fill the catalog's `branches` rows from the repo.
    fn sync(&self) {
        self.state.roots_add(&self.root).expect("add root");
        self.state.run_local_catalog_sync().expect("sync");
        assert!(
            !self
                .state
                .list_location_branches(&self.path)
                .expect("rows")
                .is_empty(),
            "sync persists branch rows"
        );
    }

    fn list(&self) -> Vec<BranchListItem> {
        self.state.list_branches(&self.path).expect("list branches")
    }

    fn remove_git_dir(&self) {
        std::fs::remove_dir_all(self.repo.path()).expect("remove git dir");
    }
}

fn init_repo(path: &Path) -> Repository {
    let mut opts = RepositoryInitOptions::new();
    opts.initial_head("main").mkpath(true);
    let repo = Repository::init_opts(path, &opts).expect("init");
    repo.remote("origin", "/nonexistent/origin")
        .expect("add origin");
    commit(&repo, "refs/heads/main", 1_000, None);
    repo
}

/// Point `refname` at a new commit made at `time_secs`.
fn commit(repo: &Repository, refname: &str, time_secs: i64, parent: Option<Oid>) -> Oid {
    let sig =
        Signature::new("test", "test@example.com", &Time::new(time_secs, 0)).expect("signature");
    let tree_id = repo.index().expect("index").write_tree().expect("tree");
    let tree = repo.find_tree(tree_id).expect("find tree");
    let parent = parent.map(|oid| repo.find_commit(oid).expect("parent"));
    let parents: Vec<_> = parent.iter().collect();
    let oid = repo
        .commit(None, &sig, &sig, refname, &tree, &parents)
        .expect("commit");
    repo.reference(refname, oid, true, "test").expect("ref");
    oid
}

/// Local branch `name` tracking `origin/<name>`, both at a commit made at `time_secs`.
fn tracked_branch(repo: &Repository, name: &str, time_secs: i64) -> Oid {
    let oid = commit(repo, &format!("refs/heads/{name}"), time_secs, None);
    repo.reference(&format!("refs/remotes/origin/{name}"), oid, true, "test")
        .expect("remote ref");
    repo.find_branch(name, BranchType::Local)
        .expect("local branch")
        .set_upstream(Some(&format!("origin/{name}")))
        .expect("set upstream");
    oid
}

fn names(items: &[BranchListItem]) -> Vec<&str> {
    items.iter().map(|item| item.name.as_str()).collect()
}

fn find<'a>(items: &'a [BranchListItem], name: &str) -> &'a BranchListItem {
    items
        .iter()
        .find(|item| item.name == name)
        .unwrap_or_else(|| panic!("{name} is listed"))
}

#[test]
fn never_synced_repo_is_listed_from_git() {
    let env = Env::new();
    assert!(
        env.state
            .list_location_branches(&env.path)
            .expect("rows")
            .is_empty(),
        "manual register does not populate branches"
    );

    assert_eq!(
        env.list(),
        vec![BranchListItem {
            name: "main".into(),
            checked_out: true,
            tracking: BranchTracking::LocalOnly,
            ahead: None,
            behind: None,
            hidden: false,
        }]
    );
}

#[test]
fn synced_repo_is_listed_from_the_catalog() {
    let env = Env::new();
    env.sync();
    commit(&env.repo, "refs/heads/after-sync", 2_000, None);

    assert_eq!(names(&env.list()), ["main"]);

    env.state.run_local_catalog_sync().expect("sync again");
    assert_eq!(names(&env.list()), ["after-sync", "main"]);
}

#[test]
fn branches_sort_by_group_then_newest_tip_then_name() {
    let env = Env::new();
    commit(&env.repo, "refs/heads/newest", 5_000, None);
    commit(&env.repo, "refs/heads/same-time-b", 3_000, None);
    commit(&env.repo, "refs/heads/same-time-a", 3_000, None);
    tracked_branch(&env.repo, "tracked-old", 4_000);
    tracked_branch(&env.repo, "tracked-new", 7_000);
    commit(&env.repo, "refs/remotes/origin/remote-old", 8_000, None);
    commit(&env.repo, "refs/remotes/origin/remote-new", 9_000, None);

    let expected = [
        ("newest", BranchTracking::LocalOnly),
        ("same-time-a", BranchTracking::LocalOnly),
        ("same-time-b", BranchTracking::LocalOnly),
        ("main", BranchTracking::LocalOnly),
        ("tracked-new", BranchTracking::LocalRemote),
        ("tracked-old", BranchTracking::LocalRemote),
        ("remote-new", BranchTracking::RemoteOnly),
        ("remote-old", BranchTracking::RemoteOnly),
    ];
    let order = |items: Vec<BranchListItem>| -> Vec<(String, BranchTracking)> {
        items.into_iter().map(|i| (i.name, i.tracking)).collect()
    };
    let expected = expected.map(|(name, tracking)| (name.to_string(), tracking));

    assert_eq!(order(env.list()), expected, "from git");
    env.sync();
    assert_eq!(order(env.list()), expected, "from the catalog");
}

#[test]
fn remote_branch_names_drop_the_remote_and_skip_head() {
    let env = Env::new();
    env.repo
        .remote("upstream", "/nonexistent/upstream")
        .expect("add upstream");
    commit(&env.repo, "refs/remotes/upstream/feature/x", 2_000, None);
    env.repo
        .reference_symbolic(
            "refs/remotes/upstream/HEAD",
            "refs/remotes/upstream/feature/x",
            true,
            "test",
        )
        .expect("remote HEAD");

    assert_eq!(names(&env.list()), ["main", "feature/x"], "from git");
    env.sync();
    assert_eq!(
        names(&env.list()),
        ["main", "feature/x"],
        "from the catalog"
    );
}

#[test]
fn branch_on_two_remotes_is_listed_once_by_its_newest_tip() {
    let env = Env::new();
    env.repo
        .remote("fork", "/nonexistent/fork")
        .expect("add fork");
    commit(&env.repo, "refs/remotes/fork/shared", 9_000, None);
    commit(&env.repo, "refs/remotes/origin/shared", 2_000, None);
    commit(&env.repo, "refs/remotes/origin/other", 5_000, None);

    assert_eq!(names(&env.list()), ["main", "shared", "other"]);
}

/// A damaged clone can hold a remote ref without its commit.
#[test]
fn remote_branch_without_its_commit_is_listed_last() {
    let env = Env::new();
    commit(&env.repo, "refs/remotes/origin/zeta", 2_000, None);
    let refs = env.repo.path().join("refs/remotes/origin");
    std::fs::write(refs.join("dangling"), format!("{}\n", "1".repeat(40))).expect("dangling ref");

    assert_eq!(names(&env.list()), ["main", "zeta", "dangling"]);
}

#[test]
fn unreadable_remote_ref_does_not_hide_the_other_branches() {
    let env = Env::new();
    commit(&env.repo, "refs/remotes/origin/good", 2_000, None);
    let refs = env.repo.path().join("refs/remotes/origin");
    std::fs::write(refs.join("broken"), "not a ref\n").expect("broken ref");

    let items = env.list();
    let listed = names(&items);
    assert!(listed.contains(&"main"), "{listed:?}");
    assert!(listed.contains(&"good"), "{listed:?}");
}

#[test]
fn ahead_and_behind_count_against_the_upstream() {
    let env = Env::new();
    let base = tracked_branch(&env.repo, "tracked", 2_000);
    let first = commit(&env.repo, "refs/heads/tracked", 2_100, Some(base));
    commit(&env.repo, "refs/heads/tracked", 2_200, Some(first));
    commit(&env.repo, "refs/remotes/origin/tracked", 2_300, Some(base));

    let counts = |items: &[BranchListItem]| {
        let tracked = find(items, "tracked");
        (tracked.ahead, tracked.behind)
    };
    assert_eq!(counts(&env.list()), (Some(2), Some(1)), "from git");
    env.sync();
    assert_eq!(counts(&env.list()), (Some(2), Some(1)), "from the catalog");
}

/// Git knows the configured upstream; the catalog only knows which names exist where.
#[test]
fn same_name_on_a_remote_without_upstream_is_tracked_only_in_the_catalog() {
    let env = Env::new();
    commit(&env.repo, "refs/heads/twin", 2_000, None);
    commit(&env.repo, "refs/remotes/origin/twin", 2_000, None);

    assert_eq!(
        find(&env.list(), "twin").tracking,
        BranchTracking::LocalOnly
    );

    env.sync();
    let items = env.list();
    let twin = find(&items, "twin");
    assert_eq!(twin.tracking, BranchTracking::LocalRemote);
    assert_eq!((twin.ahead, twin.behind), (None, None));
}

#[test]
fn hidden_branches_are_flagged_and_stay_listed() {
    let env = Env::new();
    commit(&env.repo, "refs/heads/feature", 2_000, None);
    env.state
        .set_branch_hidden(&env.path, "feature", true)
        .expect("hide");

    let hidden = |items: &[BranchListItem]| -> Vec<(String, bool)> {
        items.iter().map(|i| (i.name.clone(), i.hidden)).collect()
    };
    let expected = [("feature".to_string(), true), ("main".to_string(), false)];
    assert_eq!(hidden(&env.list()), expected, "from git");
    env.sync();
    assert_eq!(hidden(&env.list()), expected, "from the catalog");
}

#[test]
fn only_the_head_branch_is_checked_out() {
    let env = Env::new();
    tracked_branch(&env.repo, "feature", 2_000);
    env.repo.set_head("refs/heads/feature").expect("switch");

    let checked_out = |items: &[BranchListItem]| -> Vec<String> {
        let current = items.iter().filter(|i| i.checked_out);
        current.map(|i| i.name.clone()).collect()
    };
    assert_eq!(checked_out(&env.list()), ["feature"], "from git");
    env.sync();
    assert_eq!(checked_out(&env.list()), ["feature"], "from the catalog");
}

#[test]
fn detached_head_checks_out_no_branch() {
    let env = Env::new();
    let tip = env.repo.head().expect("head").target().expect("tip");
    env.repo.set_head_detached(tip).expect("detach");

    let items = env.list();
    assert_eq!(names(&items), ["main"]);
    assert!(!items[0].checked_out);
}

#[test]
fn catalog_rows_are_listed_by_name_when_the_repo_does_not_open() {
    let env = Env::new();
    commit(&env.repo, "refs/heads/zeta", 9_000, None);
    tracked_branch(&env.repo, "tracked", 4_000);
    env.sync();
    env.remove_git_dir();

    let items = env.list();
    assert_eq!(names(&items), ["main", "zeta", "tracked"]);
    assert!(items.iter().all(|i| !i.checked_out));
    let tracked = find(&items, "tracked");
    assert_eq!((tracked.ahead, tracked.behind), (None, None));
}

#[test]
fn never_synced_repo_that_does_not_open_is_an_error() {
    let env = Env::new();
    env.remove_git_dir();

    let err = env.state.list_branches(&env.path).expect_err("no git dir");
    assert!(
        matches!(&err, WorkpotError::GitUnavailable(path) if path == Path::new(&env.path)),
        "{err}"
    );
}

#[test]
fn unknown_repo_is_an_error() {
    let env = Env::new();
    let err = env
        .state
        .list_branches("/nonexistent/repo")
        .expect_err("unknown repo");
    assert!(matches!(err, WorkpotError::NotFound(_)), "{err}");
}

#[test]
fn repo_without_commits_has_no_branches() {
    let env = Env::new();
    let path = env.root.join("empty");
    Repository::init(&path).expect("init");
    let record = env.state.register_manual(&path).expect("register");

    let items = env
        .state
        .list_branches(&record.path.display().to_string())
        .expect("list branches");
    assert_eq!(items, []);
}

/// There is no checkout to open for such a repo, so it is reported instead of listed.
#[test]
fn bare_repo_without_worktree_is_an_error() {
    let env = Env::new();
    let path = env.root.join("store.git");
    Repository::init_bare(&path).expect("init bare");
    let record = env.state.register_manual(&path).expect("register");

    let err = env
        .state
        .list_branches(&record.path.display().to_string())
        .expect_err("no worktree");
    assert!(matches!(err, WorkpotError::GitUnavailable(_)), "{err}");
}
