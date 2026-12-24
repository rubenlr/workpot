#![allow(clippy::disallowed_methods)]

//! Whatever changes a repo on disk takes turns with the rest that does, repo by repo.

mod common;
#[path = "../../workpot-core/tests/common/mod.rs"]
mod core_common;

use common::{HANG, Service, Workspace};
use core_common::{git_in, git_out};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_service::protocol::error_code;
use workpot_service::{Client, ClientError};

/// Long enough to see that something waits. A wrong answer here cannot fail a correct service.
const A_WHILE: Duration = Duration::from_millis(150);

/// The repos `held` and `other`, with the branches `main` and `next`. A push, pull or fetch of
/// `held` waits until [`Self::release`], and every one writes when it begins and ends.
struct Scene {
    /// `None` once stopped, which `Drop` does after it has opened the gate.
    service: Option<Service>,
    workspace: Workspace,
}

impl Scene {
    fn new() -> Self {
        let workspace = Workspace::new();
        for name in ["held", "other"] {
            let repo = workspace.path("code").join(name);
            fs::create_dir_all(&repo).expect("mkdir");
            git_in(&repo, &["init", "-q", "-b", "main"]);
            git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
            git_in(&repo, &["branch", "next"]);
        }
        let script = workspace.path("git.sh");
        fs::write(
            &script,
            "echo \"begin $2 $(basename \"$3\")\" >>\"$1/log\"\n\
             case \"$3\" in */held) while [ ! -e \"$1/open\" ]; do sleep 0.02; done;; esac\n\
             echo \"end $2 $(basename \"$3\")\" >>\"$1/log\"\n",
        )
        .expect("script");
        let run = format!(
            "/bin/sh {} {}",
            script.display(),
            workspace.directory.path().display()
        );
        fs::write(
            workspace.path("config.toml"),
            format!(
                "watch_roots = [\"{}\"]\nfetch = \"{run} fetch {{path}}\"\n\
                 push_cmd = \"{run} push {{path}} {{branch}}\"\n\
                 pull_cmd = \"{run} pull {{path}} {{branch}}\"\n",
                workspace.path("code").display(),
            ),
        )
        .expect("config");
        let state = workspace.open_state();
        for name in ["held", "other"] {
            let repo = workspace.path("code").join(name);
            state.register_manual(&repo).expect("register");
        }
        let service = Some(workspace.serve(state, workpot_service::Limits::default()));
        Self { service, workspace }
    }

    fn service(&self) -> &Service {
        self.service.as_ref().expect("running")
    }

    fn repo(&self, name: &str) -> PathBuf {
        self.workspace.path("code").join(name)
    }

    fn head(&self, name: &str) -> String {
        git_out(&self.repo(name), &["branch", "--show-current"])
    }

    fn log(&self) -> Vec<String> {
        let log = fs::read_to_string(self.workspace.path("log")).unwrap_or_default();
        log.lines().map(str::to_string).collect()
    }

    fn wait_for(&self, entry: &str) {
        let deadline = Instant::now() + HANG;
        while !self.log().iter().any(|line| line == entry) {
            assert!(Instant::now() < deadline, "no {entry:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Call the service on a thread and a connection of its own.
    fn start<T: Send + 'static>(
        &self,
        call: impl FnOnce(&mut Client) -> Result<T, ClientError> + Send + 'static,
    ) -> Call<T> {
        let mut client = self.service().client();
        let (done, result) = mpsc::channel();
        thread::spawn(move || {
            if done.send(call(&mut client)).is_err() {
                eprintln!("the test ended before this call");
            }
        });
        Call(result)
    }

    /// A push of `held` that is under way.
    fn start_held_push(&self) -> Call<()> {
        let push = self.start(|c| c.push("held", None).map(|_| ()));
        self.wait_for("begin push held");
        push
    }

    fn release(&self) {
        fs::write(self.workspace.path("open"), "").expect("open the gate");
    }
}

impl Drop for Scene {
    fn drop(&mut self) {
        self.release();
        drop(self.service.take());
    }
}

struct Call<T>(Receiver<Result<T, ClientError>>);

impl<T: std::fmt::Debug> Call<T> {
    fn outcome(self) -> Result<T, ClientError> {
        self.0.recv_timeout(HANG).expect("no answer: deadlock?")
    }

    fn finish(self) -> T {
        self.outcome().expect("success")
    }

    fn assert_waits(&self) {
        match self.0.recv_timeout(A_WHILE) {
            Err(RecvTimeoutError::Timeout) => {}
            other => panic!("did not wait: {other:?}"),
        }
    }
}

fn assert_never_two_at_a_time(log: &[String], repo: &str) {
    let of_repo: Vec<&String> = log.iter().filter(|line| line.ends_with(repo)).collect();
    for run in of_repo.chunks(2) {
        let (begin, end) = (run[0].strip_prefix("begin "), run[1].strip_prefix("end "));
        assert!(begin.is_some() && begin == end, "{of_repo:?}");
    }
}

#[test]
fn changes_of_one_repo_take_turns() {
    let scene = Scene::new();
    let push = scene.start_held_push();

    // By path as well, because the turn belongs to the repo and not to its name.
    let path = scene.repo("held").display().to_string();
    let second_push = scene.start(move |c| c.push(path.as_str(), None).map(|_| ()));
    let pull = scene.start(|c| c.pull("held", None).map(|_| ()));
    let switch = scene.start(|c| c.switch_branch("held", "next"));
    second_push.assert_waits();
    pull.assert_waits();
    switch.assert_waits();
    assert_eq!(scene.head("held"), "main");
    scene.release();

    for call in [push, second_push, pull] {
        call.finish();
    }
    switch.finish();
    assert_eq!(scene.head("held"), "next");
    let log = scene.log();
    assert_eq!(log.iter().filter(|l| l.ends_with(" held")).count(), 6);
    assert_never_two_at_a_time(&log, " held");
}

#[test]
fn conversion_waits_for_the_push_of_its_repo() {
    let scene = Scene::new();
    let push = scene.start_held_push();
    let repo = scene.repo("held");
    let convert = scene.start(move |c| c.convert_repo(&repo, ConvertTarget::Bare, false));
    convert.assert_waits();
    scene.release();

    push.finish();
    // Refused, because the repo has no remote; only the order matters here.
    match convert.outcome() {
        Err(ClientError::Service(e)) => assert_eq!(e.code, error_code::CONVERSION_PREFLIGHT),
        other => panic!("{other:?}"),
    }
}

/// A sync has the turn that conversions of all repos need, so it must not wait for one repo.
#[test]
fn sync_passes_over_a_busy_repo_and_fetches_the_others() {
    let scene = Scene::new();
    let push = scene.start_held_push();

    scene.start(Client::sync_local).finish();

    let fetches = |repo: &str| {
        let begin = format!("begin fetch {repo}");
        scene.log().iter().filter(|line| **line == begin).count()
    };
    assert_eq!((fetches("held"), fetches("other")), (0, 1));
    scene.release();
    push.finish();
    scene.start(Client::sync_local).finish();
    assert_eq!((fetches("held"), fetches("other")), (1, 2));
}

#[test]
fn conversion_that_waits_for_its_repo_holds_up_no_other() {
    let scene = Scene::new();
    let push = scene.start_held_push();
    let held = scene.repo("held");
    let waiting = scene.start(move |c| refused_conversion(c, &held));
    waiting.assert_waits();

    let other = scene.repo("other");
    scene.start(move |c| refused_conversion(c, &other)).finish();
    scene.start(Client::sync_local).finish();

    push.assert_waits();
    scene.release();
    waiting.finish();
}

#[test]
fn conversion_that_waits_for_a_sync_holds_up_nobody() {
    let scene = Scene::new();
    let sync = scene.start(Client::sync_local);
    scene.wait_for("begin fetch held");
    scene.wait_for("end fetch other");
    let other = scene.repo("other");
    let waiting = scene.start(move |c| refused_conversion(c, &other));
    waiting.assert_waits();

    scene.start(|c| c.push("other", None)).finish();

    waiting.assert_waits();
    scene.release();
    sync.finish();
    waiting.finish();
}

/// They share a turn, so one could pass over the other and save a state of before the fetch.
#[test]
fn sync_shows_the_fetched_state_in_every_worktree() {
    let scene = Scene::new();
    let (held, linked) = (scene.repo("held"), scene.workspace.path("linked"));
    git_in(&held, &["remote", "add", "origin", "."]);
    git_in(&held, &["commit", "-q", "--allow-empty", "-m", "newer"]);
    let newer = git_out(&held, &["rev-parse", "main"]);
    git_in(&held, &["reset", "-q", "--hard", "HEAD~1"]);
    git_in(&held, &["update-ref", "refs/remotes/origin/main", "main"]);
    git_in(&held, &["branch", "-q", "-u", "origin/main", "main"]);
    git_in(&held, &["branch", "-q", "-u", "origin/main", "next"]);
    let folder = linked.to_str().expect("utf8");
    git_in(&held, &["worktree", "add", "-q", folder, "next"]);
    let mut client = scene.service().client();
    client.add_repo(&linked).expect("add");

    let sync = scene.start(Client::sync_local);
    scene.wait_for("begin fetch held");
    // Another repo or worktree has had time to be read before the fetch brings a commit.
    thread::sleep(A_WHILE);
    git_in(&held, &["update-ref", "refs/remotes/origin/main", &newer]);
    scene.release();
    sync.finish();

    let repos = client.list_repos().expect("list");
    let behind = |name: &str| repos.iter().find(|r| r.name == name).expect(name).behind;
    assert_eq!((behind("held"), behind("linked")), (Some(1), Some(1)));
    let log = scene.log();
    let fetches = log.iter().filter(|line| line.starts_with("begin fetch"));
    assert_eq!(fetches.count(), 2, "one for each repo: {log:?}");
}

#[test]
fn name_stands_for_the_repo_that_has_it_when_the_turn_comes() {
    let scene = Scene::new();
    let mut client = scene.service().client();
    client.set_alias("held", Some("mine")).expect("alias");
    let push = scene.start_held_push();
    let switch = scene.start(|c| c.switch_branch("mine", "next"));
    switch.assert_waits();

    client.set_alias("held", None).expect("clear");
    client.set_alias("other", Some("mine")).expect("alias");
    scene.release();

    push.finish();
    switch.finish();
    assert_eq!(
        (scene.head("held"), scene.head("other")),
        ("main".into(), "next".into())
    );
}

#[test]
fn other_repos_and_the_catalog_do_not_wait() {
    let scene = Scene::new();
    let push = scene.start_held_push();

    scene.start(|c| c.push("other", None)).finish();
    let switch = scene.start(|c| c.switch_branch("other", "next"));
    assert_eq!(switch.finish(), scene.repo("other").canonicalize().unwrap());
    scene
        .start(|c| {
            c.set_pinned("held", true)?;
            c.set_notes("held", Some("note"))?;
            c.list_branches("held")
        })
        .finish();
    push.assert_waits();
    assert!(!scene.log().contains(&"end push held".to_string()));
}

#[test]
fn switch_that_its_client_gave_up_on_does_not_happen() {
    let scene = Scene::new();
    let push = scene.start_held_push();
    let mut switch = scene.service().raw();
    let params = json!({"repo": "held", "branch": "next"});
    let request = json!({"protocol": 1, "id": 1, "method": "branches.switch", "params": params});
    switch.send(&request.to_string());
    thread::sleep(A_WHILE);
    drop(switch);
    // Time to notice; the assertion below holds in a correct service without it too.
    thread::sleep(A_WHILE);
    scene.release();
    push.finish();

    // Waits for whatever has the turn.
    scene.start(|c| c.push("held", None)).finish();
    assert_eq!(scene.head("held"), "main");
}

#[test]
fn whoever_waits_for_a_repo_is_refused_when_the_service_stops() {
    let scene = Scene::new();
    let push = scene.start_held_push();
    let switch = scene.start(|c| c.switch_branch("held", "next"));
    switch.assert_waits();

    let client = scene.service().client();
    let stop = thread::spawn(move || client.shut_down());
    match switch.outcome() {
        Err(ClientError::Service(e)) => assert_eq!(e.code, error_code::STOPPING),
        other => panic!("{other:?}"),
    }
    scene.release();
    push.finish();
    stop.join().expect("stop").expect("stopped");
    assert_eq!(scene.head("held"), "main");
}

#[test]
fn everything_at_once_ends_and_never_overlaps() {
    const ROUNDS: usize = 3;
    let scene = Scene::new();
    scene.release();
    let mut calls: Vec<Call<()>> = Vec::new();
    for round in 0..ROUNDS {
        for repo in ["held", "other"] {
            let branch = if round % 2 == 0 { "next" } else { "main" };
            let path: PathBuf = scene.repo(repo);
            calls.push(scene.start(move |c| c.push(repo, None).map(|_| ())));
            calls.push(scene.start(move |c| c.pull(repo, None).map(|_| ())));
            calls.push(scene.start(move |c| c.switch_branch(repo, branch).map(|_| ())));
            calls.push(scene.start(move |c| refused_conversion(c, &path)));
        }
        calls.push(scene.start(|c| c.sync_local().map(|_| ())));
        calls.push(scene.start(|c| c.sync_full().map(|_| ())));
    }
    for call in calls {
        call.finish();
    }
    for repo in [" held", " other"] {
        assert_never_two_at_a_time(&scene.log(), repo);
    }
}

fn refused_conversion(client: &mut Client, repo: &Path) -> Result<(), ClientError> {
    match client.convert_repo(repo, ConvertTarget::Bare, false) {
        Err(ClientError::Service(e)) if e.code == error_code::CONVERSION_PREFLIGHT => Ok(()),
        other => panic!("{other:?}"),
    }
}
