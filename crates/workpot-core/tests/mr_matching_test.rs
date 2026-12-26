//! Where the branch of a merge request is checked out, with real repos. All data is invented.

#![allow(clippy::disallowed_methods)]

mod common;
mod mr_data;

use common::{git_in, git_out};
use mr_data::{FakeHost, HOST, host, merge_request, open, open_state, project};
use rusqlite::params;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use workpot_core::AppState;
use workpot_core::domain::merge_request::{MergeRequestInfo, ProjectRef};
use workpot_core::services::git_state;

const SSH: &str = "git@git.example.com:acme/platform.git";
const FORK: &str = "git@git.example.com:jane/platform.git";
const BRANCH: &str = "ABC-1-cache";

struct Scene {
    _dir: tempfile::TempDir,
    /// The watch root.
    root: PathBuf,
    api: Arc<FakeHost>,
    state: AppState,
}

impl Scene {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir
            .path()
            .canonicalize()
            .expect("canonicalize")
            .join("code");
        std::fs::create_dir(&root).expect("root");
        let api = Arc::new(FakeHost::default());
        let state = open_state(dir.path(), api.clone());
        Self {
            _dir: dir,
            root,
            api,
            state,
        }
    }

    /// A repo with a commit of its own on `main`, and these remotes.
    fn repo(&self, name: &str, remotes: &[(&str, &str)]) -> PathBuf {
        let path = self.root.join(name);
        std::fs::create_dir_all(&path).expect("folder");
        git_in(&path, &["init", "-q", "-b", "main"]);
        commit(&path, name);
        for (remote, url) in remotes {
            git_in(&path, &["remote", "add", remote, url]);
        }
        path
    }

    /// As [`Self::repo`], with the branch of the merge request checked out.
    fn repo_on_branch(&self, name: &str, remotes: &[(&str, &str)]) -> PathBuf {
        let path = self.repo(name, remotes);
        git_in(&path, &["switch", "-q", "-c", BRANCH]);
        path
    }

    /// Sync the catalog, and give the folders where each of `merge_requests` is checked out.
    fn folders(&self, merge_requests: &[MergeRequestInfo]) -> Vec<Vec<String>> {
        if self.state.roots_list().expect("roots").is_empty() {
            self.state.roots_add(&self.root).expect("sync");
        } else {
            self.state.run_local_catalog_sync().expect("sync");
        }
        self.api.answers(Ok(open(merge_requests.iter().cloned())));
        self.state
            .refresh_merge_requests(&host(), &|| true)
            .expect("refresh");
        let entries = self.state.merge_requests().expect("read");
        assert_eq!(entries.len(), merge_requests.len());
        let name = |path: &Path| {
            let inner = path.strip_prefix(&self.root).expect("in the root");
            inner.display().to_string()
        };
        entries
            .iter()
            .map(|entry| entry.checkouts.iter().map(|c| name(&c.path)).collect())
            .collect()
    }

    fn folders_of(&self, merge_request: &MergeRequestInfo) -> Vec<String> {
        let mut folders = self.folders(std::slice::from_ref(merge_request));
        folders.remove(0)
    }
}

fn commit(repo: &Path, message: &str) {
    git_in(repo, &["commit", "-q", "--allow-empty", "-m", message]);
}

fn head(repo: &Path) -> Option<String> {
    Some(git_out(repo, &["rev-parse", "HEAD"]))
}

/// As if the remote had `branch` at the commit that is checked out.
fn fetched(repo: &Path, remote: &str, branch: &str) {
    let name = format!("refs/remotes/{remote}/{branch}");
    git_in(repo, &["update-ref", &name, "HEAD"]);
}

fn worktree(repo: &Path, path: &Path, branch: &str) {
    let path = path.to_str().expect("utf-8");
    git_in(repo, &["worktree", "add", "-q", "-b", branch, path, "main"]);
}

/// From the fork of Jane, with this branch and head commit.
fn from_fork(branch: &str, head_commit: Option<String>) -> MergeRequestInfo {
    MergeRequestInfo {
        source_project: Some(project("jane/platform")),
        source_branch: branch.into(),
        head_commit,
        ..merge_request(1)
    }
}

fn on_branch(branch: &str) -> MergeRequestInfo {
    MergeRequestInfo {
        source_branch: branch.into(),
        ..merge_request(1)
    }
}

#[test]
fn remote_url_can_be_written_in_any_way() {
    for url in [
        SSH,
        "git@git.example.com:acme/platform",
        "ssh://git@git.example.com/acme/platform.git",
        "ssh://git@git.example.com:2222/acme/platform.git",
        "https://git.example.com/acme/platform.git",
        "https://git.example.com:8443/acme/platform",
        "https://me@Git.Example.com/acme/platform/",
        "git@git.example.com:Acme/Platform.git",
    ] {
        let scene = Scene::new();
        scene.repo_on_branch("app", &[("origin", url)]);
        assert_eq!(scene.folders_of(&merge_request(1)), ["app"], "{url}");
    }
}

#[test]
fn other_projects_and_branches_do_not_match() {
    let scene = Scene::new();
    // The same name of the branch in another project, on another host, and without a remote.
    let other = "git@git.example.com:acme/platform/api.git";
    scene.repo_on_branch("other", &[("origin", other)]);
    let elsewhere = "git@github.com:acme/platform.git";
    scene.repo_on_branch("elsewhere", &[("origin", elsewhere)]);
    scene.repo_on_branch("local", &[]);
    scene.repo_on_branch("folder", &[("origin", "/srv/acme/platform")]);
    // The right project, on another branch.
    scene.repo("app", &[("origin", SSH)]);
    assert_eq!(scene.folders_of(&merge_request(1)), Vec::<String>::new());
}

#[test]
fn two_repos_with_the_same_branch_have_their_own_merge_requests() {
    let scene = Scene::new();
    scene.repo_on_branch("app", &[("origin", SSH)]);
    let nested = "https://git.example.com/acme/platform/libs/api.git";
    scene.repo_on_branch("api", &[("origin", nested)]);
    let mut second = on_branch(BRANCH);
    second.target_project = project("acme/platform/libs/api");
    second.source_project = Some(second.target_project.clone());
    assert_eq!(
        scene.folders(&[merge_request(1), second]),
        [["app"], ["api"]]
    );
}

#[test]
fn every_clone_and_linked_worktree_on_the_branch_counts() {
    let scene = Scene::new();
    let app = scene.repo("app", &[("origin", SSH)]);
    worktree(&app, &scene.root.join("app-cache"), BRANCH);
    let second = scene.repo_on_branch("second", &[("origin", SSH)]);
    let merge_request = MergeRequestInfo {
        head_commit: head(&second),
        ..merge_request(1)
    };
    // The one at the commit of the merge request comes first.
    assert_eq!(scene.folders_of(&merge_request), ["second", "app-cache"]);

    // Outside of the watch root, so that only its repo is in the catalog.
    let outside = scene.root.with_file_name("outside");
    worktree(&app, &outside, "feature/x");
    scene.state.run_local_catalog_sync().expect("sync");
    scene.api.answers(Ok(open([on_branch("feature/x")])));
    scene
        .state
        .refresh_merge_requests(&host(), &|| true)
        .expect("refresh");
    let [entry] = scene
        .state
        .merge_requests()
        .expect("read")
        .try_into()
        .expect("one");
    let [checkout] = entry.checkouts.try_into().expect("one checkout");
    assert_eq!(checkout.path, outside);
    assert_eq!(checkout.git_common_dir, app.join(".git"));
}

#[test]
fn bare_layout_matches_by_its_worktrees_only() {
    let scene = Scene::new();
    let seed = scene.repo("seed", &[]);
    let bare = scene.root.join("app/.bare");
    let bare_path = bare.to_str().expect("utf-8");
    git_in(&seed, &["clone", "-q", "--bare", ".", bare_path]);
    git_in(&bare, &["remote", "set-url", "origin", SSH]);
    // HEAD of the bare repo is on the branch, but nobody has it checked out.
    git_in(&bare, &["branch", BRANCH, "main"]);
    let on_head = format!("refs/heads/{BRANCH}");
    git_in(&bare, &["symbolic-ref", "HEAD", &on_head]);
    assert_eq!(scene.folders_of(&merge_request(1)), Vec::<String>::new());

    let tree = scene.root.join("app/cache");
    git_in(
        &bare,
        &[
            "worktree",
            "add",
            "-q",
            tree.to_str().expect("utf-8"),
            BRANCH,
        ],
    );
    assert_eq!(scene.folders_of(&merge_request(1)), ["app/cache"]);
}

#[test]
fn branch_name_is_compared_as_it_is() {
    let names = [
        "feature/ABC-1/caf\u{e9}",
        "\u{4f5c}\u{696d}/1",
        "it's-%-\"x\"",
    ];
    for name in names {
        let scene = Scene::new();
        let app = scene.repo("app", &[("origin", SSH)]);
        git_in(&app, &["switch", "-q", "-c", name]);
        assert_eq!(scene.folders_of(&on_branch(name)), ["app"], "{name}");
        let upper = on_branch(&name.to_uppercase());
        if upper.source_branch != name {
            assert_eq!(scene.folders_of(&upper), Vec::<String>::new());
        }
    }
}

#[test]
fn detached_head_is_on_no_branch() {
    let scene = Scene::new();
    let app = scene.repo_on_branch("app", &[("origin", SSH)]);
    let commit = head(&app).expect("commit");
    git_in(&app, &["checkout", "-q", "--detach"]);
    let same_project = MergeRequestInfo {
        head_commit: Some(commit.clone()),
        ..merge_request(1)
    };
    assert_eq!(scene.folders_of(&same_project), Vec::<String>::new());
    // What the catalog has instead of the branch.
    let named_like_commit = MergeRequestInfo {
        source_branch: commit[..7].into(),
        ..same_project
    };
    assert_eq!(scene.folders_of(&named_like_commit), Vec::<String>::new());
}

#[test]
fn fork_with_a_remote_matches_by_branch() {
    let scene = Scene::new();
    let remotes = [("origin", FORK), ("upstream", SSH)];
    let app = scene.repo_on_branch("app", &remotes);
    // Neither fetched nor pushed since: the commit is another one.
    let merge_request = from_fork(BRANCH, Some("2".repeat(40)));
    assert_eq!(scene.folders_of(&merge_request), ["app"]);

    // A clone of the fork alone.
    let scene = Scene::new();
    scene.repo_on_branch("fork", &[("origin", FORK)]);
    assert_eq!(scene.folders_of(&merge_request), ["fork"]);
    drop(app);
}

#[test]
fn branch_that_the_project_and_the_fork_both_have_needs_the_commit() {
    let scene = Scene::new();
    let remotes = [("origin", SSH), ("jane", FORK)];
    let app = scene.repo("app", &remotes);
    let not_ours = from_fork("main", Some("2".repeat(40)));
    assert_eq!(scene.folders_of(&not_ours), Vec::<String>::new());
    // Merged by now, or `main` of the project itself.
    let into_main = from_fork("main", head(&app));
    assert_eq!(scene.folders_of(&into_main), Vec::<String>::new());
    let elsewhere = MergeRequestInfo {
        target_branch: Some("next".into()),
        ..into_main
    };
    assert_eq!(scene.folders_of(&elsewhere), ["app"]);

    git_in(&app, &["switch", "-q", "-c", "topic"]);
    for remote in ["origin", "jane"] {
        fetched(&app, remote, "topic");
    }
    let not_ours = from_fork("topic", Some("2".repeat(40)));
    assert_eq!(scene.folders_of(&not_ours), Vec::<String>::new());
    assert_eq!(scene.folders_of(&from_fork("topic", head(&app))), ["app"]);
    // Without a fork, the name is enough.
    assert_eq!(scene.folders_of(&on_branch("topic")), ["app"]);
}

/// Which remote is the fork is not known. Two clones can call another one `origin`.
#[test]
fn branch_of_the_project_is_not_taken_for_the_one_of_a_fork() {
    let of_fork = |commit| from_fork(BRANCH, commit);
    let elsewhere = || of_fork(Some("2".repeat(40)));
    let two_clones = Scene::new();
    let app = two_clones.repo_on_branch("app", &[("origin", SSH)]);
    fetched(&app, "origin", BRANCH);
    let fork = two_clones.repo("fork", &[("origin", FORK), ("upstream", SSH)]);
    fetched(&fork, "origin", BRANCH);
    assert_eq!(two_clones.folders_of(&elsewhere()), Vec::<String>::new());

    // The branch of the fork was never fetched, or is deleted.
    let scene = Scene::new();
    let app = scene.repo_on_branch("app", &[("origin", SSH), ("jane", FORK)]);
    fetched(&app, "origin", BRANCH);
    assert_eq!(scene.folders_of(&elsewhere()), Vec::<String>::new());

    // Ahead of what was pushed to the fork.
    let pushed = head(&app);
    commit(&app, "not pushed");
    assert_eq!(scene.folders_of(&of_fork(pushed)), ["app"]);
}

/// They have the same commit after a fast-forward merge.
#[test]
fn long_lived_branches_are_no_checkout_of_a_fork() {
    let scene = Scene::new();
    let app = scene.repo("app", &[("origin", SSH)]);
    worktree(&app, &scene.root.join("release"), "release-1.0");
    worktree(&app, &scene.root.join("next"), "next");
    worktree(&app, &scene.root.join("review"), "review-jane");
    let merged = MergeRequestInfo {
        target_branch: Some("release-1.0".into()),
        ..from_fork(BRANCH, head(&app))
    };
    fetched(&app, "origin", "next");
    assert_eq!(scene.folders_of(&merged), ["review"]);

    // Of the same name in the fork.
    let named_like_target = MergeRequestInfo {
        source_branch: "release-1.0".into(),
        ..merged
    };
    assert_eq!(scene.folders_of(&named_like_target), ["review"]);
}

/// The own fork was renamed, or its remote goes by a name from the configuration of SSH.
#[test]
fn fork_with_another_url_matches_by_branch_and_commit() {
    for url in [
        "git@work:jane/platform.git",
        "git@git.example.com:jane/old-name.git",
    ] {
        let scene = Scene::new();
        let app = scene.repo_on_branch("app", &[("origin", url), ("upstream", SSH)]);
        fetched(&app, "origin", BRANCH);
        let pushed = from_fork(BRANCH, head(&app));
        assert_eq!(scene.folders_of(&pushed), ["app"], "{url}");
        commit(&app, "not pushed");
        assert_eq!(scene.folders_of(&pushed), ["app"], "{url}");
    }
}

#[test]
fn fork_without_a_remote_matches_by_commit() {
    let scene = Scene::new();
    let app = scene.repo("app", &[("origin", SSH)]);
    git_in(&app, &["switch", "-q", "-c", "review-jane"]);
    commit(&app, "from Jane");
    let commit_of_jane = head(&app);
    let merge_request = from_fork(BRANCH, commit_of_jane.clone());
    assert_eq!(scene.folders_of(&merge_request), ["app"]);

    git_in(&app, &["checkout", "-q", "--detach"]);
    assert_eq!(scene.folders_of(&merge_request), ["app"]);
    // Deleted, or hidden from the user.
    let mut orphan = merge_request.clone();
    orphan.source_project = None;
    assert_eq!(scene.folders_of(&orphan), ["app"]);

    // In a worktree that is not in the catalog itself.
    git_in(&app, &["switch", "-q", "main"]);
    let outside = scene.root.with_file_name("outside");
    let commit = commit_of_jane.expect("commit");
    let path = outside.to_str().expect("utf-8");
    git_in(&app, &["worktree", "add", "-q", "--detach", path, &commit]);
    scene.state.run_local_catalog_sync().expect("sync");
    let entries = scene.state.merge_requests().expect("read");
    assert_eq!(entries[0].checkouts[0].path, outside);

    let other_commit = from_fork(BRANCH, Some("2".repeat(40)));
    assert_eq!(scene.folders_of(&other_commit), Vec::<String>::new());
}

/// After the merge, the target branch can have the same commit.
#[test]
fn default_branch_is_no_checkout_of_a_fork() {
    let scene = Scene::new();
    let app = scene.repo("app", &[("origin", SSH)]);
    let merged = from_fork(BRANCH, head(&app));
    assert_eq!(scene.folders_of(&merged), Vec::<String>::new());
}

/// The remotes still have the old URL, which the host redirects.
#[test]
fn renamed_project_matches_by_branch_and_commit() {
    let old = "git@git.example.com:acme/old-name.git";
    let scene = Scene::new();
    let app = scene.repo_on_branch("app", &[("origin", old)]);
    let with_commit = |head_commit| MergeRequestInfo {
        head_commit,
        ..merge_request(1)
    };
    let pushed = head(&app);
    assert_eq!(scene.folders_of(&with_commit(pushed.clone())), ["app"]);
    let other = with_commit(Some("2".repeat(40)));
    assert_eq!(scene.folders_of(&other), Vec::<String>::new());

    // Ahead of what was pushed.
    fetched(&app, "origin", BRANCH);
    commit(&app, "not pushed");
    assert_eq!(scene.folders_of(&with_commit(pushed)), ["app"]);
    assert_eq!(scene.folders_of(&with_commit(None)), Vec::<String>::new());
}

/// Every repo has a default branch, so it proves nothing even with the same commit.
#[test]
fn default_branch_of_a_renamed_project_does_not_match() {
    let old = "git@git.example.com:acme/old-name.git";
    let scene = Scene::new();
    let app = scene.repo("app", &[("origin", old)]);
    let merge_request = MergeRequestInfo {
        head_commit: head(&app),
        ..on_branch("main")
    };
    assert_eq!(scene.folders_of(&merge_request), Vec::<String>::new());
}

#[test]
fn commit_proves_nothing_about_another_repo() {
    let old = "git@git.example.com:acme/old-name.git";
    let scene = Scene::new();
    // It has the commit, but another branch checked out.
    let other_branch = scene.repo("fetched", &[("origin", old)]);
    fetched(&other_branch, "origin", BRANCH);
    scene.repo_on_branch("other", &[("origin", old)]);
    let merge_request = MergeRequestInfo {
        head_commit: head(&other_branch),
        ..merge_request(1)
    };
    assert_eq!(scene.folders_of(&merge_request), Vec::<String>::new());
}

/// The commit only stands in for a remote as long as no repo has the right one.
#[test]
fn copy_in_another_project_does_not_match_when_the_project_is_known() {
    let scene = Scene::new();
    let other = "git@git.example.com:jane/copy.git";
    let copy = scene.repo_on_branch("copy", &[("origin", other)]);
    scene.repo("app", &[("origin", SSH)]);
    let merge_request = MergeRequestInfo {
        head_commit: head(&copy),
        ..merge_request(1)
    };
    assert_eq!(scene.folders_of(&merge_request), Vec::<String>::new());
}

#[test]
fn host_can_have_its_projects_in_a_folder_of_its_website() {
    let scene = Scene::new();
    scene.repo_on_branch("ssh", &[("origin", SSH)]);
    let https = "https://git.example.com/gitlab/acme/platform.git";
    scene.repo_on_branch("https", &[("origin", https)]);
    let in_folder = ProjectRef {
        path: "acme/platform".into(),
        web_url: Some(format!("https://{HOST}/gitlab/acme/platform")),
    };
    let merge_request = MergeRequestInfo {
        target_project: in_folder.clone(),
        source_project: Some(in_folder),
        ..merge_request(1)
    };
    assert_eq!(scene.folders_of(&merge_request), ["https", "ssh"]);
}

#[test]
fn merge_requests_stay_when_their_repo_leaves_the_catalog() {
    let scene = Scene::new();
    let app = scene.repo_on_branch("app", &[("origin", SSH)]);
    assert_eq!(scene.folders_of(&merge_request(1)), ["app"]);

    scene.state.remove_repo(&app).expect("remove");

    let entries = scene.state.merge_requests().expect("read");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].checkouts, []);
}

#[test]
fn repo_that_was_not_synced_yet_matches_by_branch_and_commit() {
    let scene = Scene::new();
    let app = scene.repo_on_branch("app", &[("origin", SSH)]);
    scene.state.register_manual(&app).expect("register");
    let refresh = |conn: &rusqlite::Connection| git_state::refresh_and_persist(conn, &app);
    scene.state.db().with_write(refresh).expect("refresh");
    let merge_request = MergeRequestInfo {
        head_commit: head(&app),
        ..merge_request(1)
    };
    scene.api.answers(Ok(open([merge_request])));
    let asked = scene.state.refresh_merge_requests(&host(), &|| true);
    asked.expect("refresh");
    let entries = scene.state.merge_requests().expect("read");
    assert_eq!(entries[0].checkouts[0].path, app);
}

#[test]
fn hosts_of_the_catalog_are_those_of_its_remotes() {
    let scene = Scene::new();
    let github = "ssh://git@ssh.github.com:443/acme/tools.git";
    scene.repo("app", &[("origin", SSH), ("backup", "/srv/backup.git")]);
    scene.repo(
        "api",
        &[("origin", "https://Git.Example.com:8443/acme/api")],
    );
    scene.repo("tools", &[("origin", github)]);
    scene.repo("local", &[]);
    scene.repo("file", &[("origin", "file:///srv/acme/x.git")]);
    scene.state.roots_add(&scene.root).expect("sync");
    let hosts = scene.state.catalog_remote_hosts().expect("hosts");
    assert_eq!(hosts.into_iter().collect::<Vec<_>>(), [HOST, "github.com"]);
}

/// `workpot list` works out the matches each time.
#[test]
fn matching_is_fast_in_a_big_catalog() {
    const REPOS: usize = 1_000;
    const MERGE_REQUESTS: usize = 200;
    let scene = Scene::new();
    let fill = |conn: &rusqlite::Connection| {
        let tx = conn.unchecked_transaction()?;
        for i in 0..REPOS {
            let (path, url) = (format!("/code/{i}"), format!("{HOST}/acme/{i}"));
            tx.execute(
                "INSERT INTO projects (id, root_remote_normalized, created_at) VALUES (?1, ?1, 0)",
                params![url],
            )?;
            tx.execute(
                "INSERT INTO project_remotes (project_id, url_normalized, url_raw, role)
                 VALUES (?1, ?1, ?1, 'root')",
                params![url],
            )?;
            tx.execute(
                "INSERT INTO locations (path, name, registered_at, git_common_dir, branch, is_dirty,
                                        head_commit, project_id)
                 VALUES (?1, ?1, 0, ?1 || '/.git', 'main', 0, ?2, ?3)",
                params![path, "1".repeat(40), url],
            )?;
            for branch in 0..50 {
                tx.execute(
                    "INSERT INTO branches (location_path, name, kind, tip_oid, remote_name)
                     VALUES (?1, 'topic-' || ?2, 'local', ?3, ''),
                            (?1, 'topic-' || ?2, 'remote', ?3, 'origin')",
                    params![path, branch, "1".repeat(40)],
                )?;
            }
            tx.execute(
                "INSERT INTO worktrees VALUES (?1, ?1, 'main'), (?1 || '-tree', ?1, 'topic-7')",
                params![path],
            )?;
        }
        Ok(tx.commit()?)
    };
    scene.state.db().with_write(fill).expect("fill");
    let of_repo = |i: usize| {
        let mut info = merge_request(i as u64 + 1);
        info.target_project = project(&format!("acme/{i}"));
        info.source_branch = format!("topic-{}", i % 50);
        // Every kind of match has its turn.
        info.source_project = match i % 4 {
            0 => Some(project("jane/fork")),
            1 => None,
            _ => Some(info.target_project.clone()),
        };
        info
    };
    let answer = open((0..MERGE_REQUESTS).map(of_repo));
    scene.api.answers(Ok(answer));
    scene
        .state
        .refresh_merge_requests(&host(), &|| true)
        .expect("refresh");

    let started = Instant::now();
    let entries = scene.state.merge_requests().expect("read");
    let elapsed = started.elapsed();

    println!("matched in {elapsed:?}");
    assert_eq!(entries.len(), MERGE_REQUESTS);
    let matched = entries.iter().filter(|e| !e.checkouts.is_empty()).count();
    assert!(matched > 0);
    // Far more than it takes, for a slow machine and a build without optimization.
    assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
}
