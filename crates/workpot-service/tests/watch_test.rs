#![allow(clippy::disallowed_methods)]

//! The service notices what happens in the active repos, without a sync. How it copes with
//! failures and with time is covered by the unit tests of the crate.

mod common;
#[path = "../../workpot-core/tests/common/mod.rs"]
mod core_common;

use common::{HANG, Service, Workspace};
use core_common::{add_worktree, git_in, git_out, make_bare};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::RepoRecord;
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_service::protocol::{Event, event};
use workpot_service::{Client, ClientError, EventStream};

/// How soon a commit has to show up.
const SOON: Duration = Duration::from_secs(5);

/// Longer than events take to be noticed and looked at.
const QUIET: Duration = Duration::from_secs(3);

fn text(path: &Path) -> &str {
    path.to_str().expect("utf8")
}

/// A repo with one commit on `main`, by its canonical path.
fn new_repo(workspace: &Workspace, name: &str) -> PathBuf {
    let path = workspace.path(name);
    fs::create_dir(&path).expect("mkdir");
    git_in(&path, &["init", "-q", "-b", "main"]);
    commit(&path);
    path.canonicalize().expect("canonical path")
}

/// Returns the new commit.
fn commit(repo: &Path) -> String {
    git_in(repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
    git_out(repo, &["rev-parse", "HEAD"])
}

/// Looks regularly only every hour, so that only events can tell what is new.
fn without_polling(workspace: &Workspace) {
    configure(workspace, "active_refresh_seconds = 3600");
}

fn configure(workspace: &Workspace, service: &str) {
    let config = format!("[service]\nfull_sync_minutes = 0\n{service}\n");
    fs::write(workspace.path("config.toml"), config).expect("config");
}

fn record(client: &mut Client, repo: &Path) -> RepoRecord {
    let repos = client.list_repos().expect("list");
    let found = repos.into_iter().find(|record| record.path == repo);
    found.unwrap_or_else(|| panic!("no {}", repo.display()))
}

fn wait_for(what: &str, limit: Duration, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + limit;
    while !is_so() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_commit(service: &Service, repo: &Path, commit: &str, limit: Duration) {
    let mut client = service.client();
    wait_for(&format!("{commit} in {}", repo.display()), limit, || {
        record(&mut client, repo).head_commit.as_deref() == Some(commit)
    });
}

/// Add and pin repos, and wait until the service has looked at each of them. It watches first.
fn pin(service: &Service, repos: &[&Path]) {
    let mut client = service.client();
    for repo in repos {
        client.add_repo(repo).expect("add");
        client.set_pinned(text(repo), true).expect("pin");
        wait_for_commit(service, repo, &git_out(repo, &["rev-parse", "HEAD"]), HANG);
    }
}

fn events_until_quiet(stream: &mut EventStream) -> Vec<Event> {
    let mut events = Vec::new();
    loop {
        match stream.next_event(QUIET) {
            Ok(event) => events.push(event),
            Err(ClientError::TimedOut) => return events,
            Err(e) => panic!("{e}"),
        }
    }
}

fn next_change(stream: &mut EventStream, repo: &Path, limit: Duration) {
    let deadline = Instant::now() + limit;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let event = stream.next_event(left).expect("repo.changed in time");
        if event.event == event::REPO_CHANGED && event.path.as_deref() == Some(repo) {
            return;
        }
    }
}

#[test]
fn commit_in_an_active_repo_shows_up_without_a_sync() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    let repo = new_repo(&workspace, "api");
    let service = workspace.start();
    pin(&service, &[&repo]);
    let mut events = service.client().subscribe().expect("subscribe");

    let first = commit(&repo);

    next_change(&mut events, &repo, SOON);
    let mut client = service.client();
    let after = record(&mut client, &repo);
    assert_eq!(after.head_commit, Some(first));
    assert_eq!(after.is_dirty, Some(false));

    // Again, because git replaces its files instead of changing them.
    let second = commit(&repo);
    wait_for_commit(&service, &repo, &second, SOON);
    git_in(&repo, &["switch", "-q", "-c", "topic"]);
    wait_for("the branch", SOON, || {
        record(&mut client, &repo).branch.as_deref() == Some("topic")
    });
    let status = client.status(HANG).expect("status");
    assert_eq!(status.sync.last_local, None, "nothing has synced");
    assert_eq!(status.problems, []);
}

#[test]
fn commit_in_a_linked_worktree_shows_up_and_so_does_a_new_worktree() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    let repo = new_repo(&workspace, "api");
    let linked = workspace.path("api-topic");
    add_worktree(&repo, &linked, "topic");
    let linked = linked.canonicalize().expect("canonical path");
    let service = workspace.start();
    service.client().add_repo(&linked).expect("add");
    // Only the main one: the others belong to the same project.
    pin(&service, &[&repo]);
    let head = git_out(&linked, &["rev-parse", "HEAD"]);
    wait_for_commit(&service, &linked, &head, HANG);
    let mut events = service.client().subscribe().expect("subscribe");

    let new = commit(&linked);

    next_change(&mut events, &linked, SOON);
    let mut client = service.client();
    assert_eq!(record(&mut client, &linked).head_commit, Some(new));
    assert_eq!(record(&mut client, &repo).head_commit, Some(head));

    // Without a branch only the files of this worktree change.
    git_in(&linked, &["switch", "-q", "--detach"]);
    let detached = commit(&linked);
    wait_for_commit(&service, &linked, &detached, SOON);
    events_until_quiet(&mut events);
    add_worktree(&repo, &workspace.path("api-other"), "other");
    let deadline = Instant::now() + SOON;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if events.next_event(left).expect("in time").event == event::WORKTREE_CHANGED {
            break;
        }
    }
}

#[test]
fn first_worktree_of_a_repo_is_watched_from_then_on() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    let repo = new_repo(&workspace, "api");
    assert!(!repo.join(".git/worktrees").exists());
    let service = workspace.start();
    pin(&service, &[&repo]);
    let linked = workspace.path("api-topic");
    add_worktree(&repo, &linked, "topic");
    let linked = linked.canonicalize().expect("canonical path");
    git_in(&linked, &["switch", "-q", "--detach"]);
    service.client().add_repo(&linked).expect("add");

    let new = commit(&linked);

    wait_for_commit(&service, &linked, &new, SOON);
}

#[test]
fn bare_layout_with_worktrees_is_watched() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    let source = new_repo(&workspace, "source");
    let bare = workspace.path("api.git");
    git_in(
        &source,
        &["clone", "-q", "--bare", text(&source), text(&bare)],
    );
    let linked = workspace.path("api-topic");
    add_worktree(&bare, &linked, "topic");
    let linked = linked.canonicalize().expect("canonical path");
    let service = workspace.start();
    pin(&service, &[&linked]);

    let new = commit(&linked);

    wait_for_commit(&service, &linked, &new, SOON);
}

#[test]
fn what_nobody_uses_causes_no_refresh() {
    let workspace = Workspace::new();
    // Looks as often as possible, which must not cause events or more looks either.
    configure(&workspace, "active_refresh_seconds = 5");
    let repo = new_repo(&workspace, "api");
    fs::write(repo.join("file"), "text").expect("write");
    git_in(&repo, &["add", "file"]);
    commit(&repo);
    // Git and libgit2 would both like to note in the index that this did not change.
    let again = fs::read(repo.join("file")).expect("read");
    fs::write(repo.join("file"), again).expect("write");
    let linked = workspace.path("api-topic");
    add_worktree(&repo, &linked, "topic");
    let service = workspace.start();
    service.client().add_repo(&linked).expect("add");
    pin(&service, &[&repo]);
    let mut events = service.client().subscribe().expect("subscribe");
    events_until_quiet(&mut events);
    let refreshed_at = || record(&mut service.client(), &repo).git_refreshed_at;

    let mut times = BTreeSet::from([refreshed_at()]);
    let until = Instant::now() + Duration::from_secs(12);
    while Instant::now() < until {
        times.insert(refreshed_at());
        thread::sleep(Duration::from_millis(50));
    }

    assert!(times.len() > 1, "it is still looked at");
    assert!(times.len() <= 4, "looked at too often: {times:?}");
    let events: Vec<Event> = events_until_quiet(&mut events);
    assert_eq!(events, [], "nothing has changed");
}

#[test]
fn edited_file_is_found_by_looking_regularly() {
    let workspace = Workspace::new();
    configure(&workspace, "active_refresh_seconds = 5");
    let repo = new_repo(&workspace, "api");
    fs::write(repo.join("file"), "").expect("write");
    git_in(&repo, &["add", "file"]);
    commit(&repo);
    let service = workspace.start();
    pin(&service, &[&repo]);

    fs::write(repo.join("file"), "edited").expect("write");

    let mut client = service.client();
    wait_for("the edited file", HANG, || {
        record(&mut client, &repo).is_dirty == Some(true)
    });
}

#[test]
fn pin_and_open_make_a_repo_active_and_unpin_ends_it() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    let pinned = new_repo(&workspace, "pinned");
    let opened = new_repo(&workspace, "opened");
    let idle = new_repo(&workspace, "idle");
    let service = workspace.start();
    let mut client = service.client();
    for repo in [&pinned, &opened, &idle] {
        client.add_repo(repo).expect("add");
    }
    let of_idle = record(&mut client, &idle).head_commit;

    client.set_pinned(text(&pinned), true).expect("pin");
    client.mark_opened(&opened).expect("open");

    for repo in [&pinned, &opened] {
        wait_for_commit(&service, repo, &git_out(repo, &["rev-parse", "HEAD"]), HANG);
        wait_for_commit(&service, repo, &commit(repo), SOON);
    }

    client.set_pinned(text(&pinned), false).expect("unpin");
    // The other one shows that the service has got that far.
    wait_for_commit(&service, &opened, &commit(&opened), SOON);
    thread::sleep(QUIET);
    let before = record(&mut client, &pinned).head_commit;
    commit(&pinned);
    commit(&idle);
    wait_for_commit(&service, &opened, &commit(&opened), SOON);
    thread::sleep(QUIET);
    assert_eq!(record(&mut client, &pinned).head_commit, before);
    assert_eq!(record(&mut client, &idle).head_commit, of_idle);
}

#[test]
fn deleted_repo_stays_as_it_was_and_the_others_go_on() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    let gone = new_repo(&workspace, "gone");
    let other = new_repo(&workspace, "other");
    let service = workspace.start();
    pin(&service, &[&gone, &other]);
    let before = record(&mut service.client(), &gone).head_commit;

    fs::remove_dir_all(&gone).expect("delete");

    wait_for_commit(&service, &other, &commit(&other), SOON);
    thread::sleep(QUIET);
    let after = record(&mut service.client(), &gone);
    assert_eq!(after.head_commit, before, "a sync decides what goes");
    assert_eq!(after.git_state_error, None);
}

#[test]
fn repo_that_was_replaced_is_followed_at_its_place() {
    let workspace = Workspace::new();
    configure(&workspace, "active_refresh_seconds = 5");
    let repo = new_repo(&workspace, "api");
    let service = workspace.start();
    pin(&service, &[&repo]);

    let elsewhere = workspace.path("api-old");
    fs::rename(&repo, &elsewhere).expect("move away");
    assert_eq!(new_repo(&workspace, "api"), repo);
    git_in(&repo, &["switch", "-q", "-c", "topic"]);
    let new = commit(&repo);
    commit(&elsewhere);

    wait_for_commit(&service, &repo, &new, HANG);
    wait_for_commit(&service, &repo, &commit(&repo), HANG);
}

#[test]
fn converted_repo_is_watched_at_its_new_place() {
    let workspace = Workspace::new();
    without_polling(&workspace);
    // Only a repo with nothing to lose can be converted.
    let upstream = make_bare(workspace.directory.path(), "upstream");
    let repo = workspace.path("api");
    let clone = ["clone", "-q", text(&upstream), text(&repo)];
    git_in(workspace.directory.path(), &clone);
    let repo = repo.canonicalize().expect("canonical path");
    let service = workspace.start();
    pin(&service, &[&repo]);

    service
        .client()
        .convert_repo(&repo, ConvertTarget::Bare, false)
        .expect("convert");

    let records = service.client().list_repos().expect("list");
    let [bare] = records.as_slice() else {
        panic!("not one repo: {records:?}");
    };
    assert_ne!(bare.git_common_dir, repo.join(".git").display().to_string());
    let listed = git_out(&bare.path, &["worktree", "list", "--porcelain"]);
    let checkout = listed
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .find(|path| *path != bare.path)
        .expect("a worktree");
    // The branch of the worktree is also the one that the bare repo names.
    wait_for_commit(&service, &bare.path, &commit(&checkout), SOON);
}
