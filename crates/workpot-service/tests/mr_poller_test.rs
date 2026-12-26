#![allow(clippy::disallowed_methods)]

//! What clients see of the MRs of the user after a poll. When hosts are polled is covered next to
//! the poller, with a clock of the tests.

mod common;
#[path = "../../workpot-core/tests/mr_data/mod.rs"]
mod mr_data;

use common::{HANG, Service, Workspace, git_repo};
use mr_data::{FakeHost, HOST, merge_request, open, outcome, project};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use workpot_core::domain::merge_request::{
    Author, MergeRequestInfo, MergeRequestState, PipelineState, ReviewState, Roles,
};
use workpot_core::infra::git::prepare_git_command;
use workpot_core::infra::remote_provider::RemoteError;
use workpot_core::infra::store::open_connection;
use workpot_service::protocol::{Event, MergeRequestList, event};
use workpot_service::{EventStream, Limits};

/// A service with the repo `api`, whose remote is on the host that the tests control.
struct Scene {
    workspace: Workspace,
    api: Arc<FakeHost>,
    service: Service,
}

impl Scene {
    fn start() -> Self {
        let workspace = Workspace::new();
        let repo = workspace.path("api");
        git_repo(&repo);
        let url = format!("https://{HOST}/acme/platform.git");
        git(&repo, &["remote", "add", "origin", &url]);
        git(&repo, &["checkout", "-q", "-b", "ABC-1-cache"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let linked = workspace.path("api-ABC-2");
        let linked = linked.to_str().expect("utf8");
        git(
            &repo,
            &["worktree", "add", "-q", "-b", "ABC-2-cache", linked],
        );
        let api = Arc::new(FakeHost::default());
        let state = workspace.open_state().with_remote_api(api.clone());
        state.register_manual(&repo).expect("register");
        let service = workspace.serve(state, Limits::default());
        // Reads the remotes and the branches.
        service.client().sync_local().expect("sync");
        Self {
            workspace,
            api,
            service,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.workspace.path(name).canonicalize().expect("path")
    }

    fn poll(&self, merge_requests: impl IntoIterator<Item = MergeRequestInfo>) -> MergeRequestList {
        self.api.answers(Ok(open(merge_requests)));
        self.refresh()
    }

    fn refresh(&self) -> MergeRequestList {
        let list = self.service.client().refresh_merge_requests();
        list.expect("refresh")
    }

    fn subscribe(&self) -> EventStream {
        self.service.client().subscribe().expect("subscribe")
    }

    /// All events up to now. Runs a sync that does nothing, to know where they end.
    fn events(&self, stream: &mut EventStream) -> Vec<Event> {
        self.service.client().sync_remote().expect("no remotes");
        let mut events = Vec::new();
        loop {
            let event = stream.next_event(HANG).expect("event");
            if event.event == event::SYNC_FINISHED {
                return events;
            }
            if event.event != event::SYNC_STARTED {
                events.push(event);
            }
        }
    }
}

fn git(directory: &Path, args: &[&str]) {
    let mut git = Command::new("git");
    prepare_git_command(&mut git, "git");
    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let status = git.arg("-C").arg(directory).args(identity).args(args);
    assert!(status.status().expect("git").success(), "{args:?}");
}

/// Of somebody else, whose approval is missing.
fn waiting(number: u64) -> MergeRequestInfo {
    let mut info = merge_request(number);
    info.approval.approved = Some(false);
    info.approval.left = Some(1);
    info.approval.approved_by = Some(Vec::new());
    info
}

/// Number, and status before and after, of events that must all be about MRs.
fn changes(events: &[Event]) -> Vec<(u64, Option<&str>, Option<&str>)> {
    events
        .iter()
        .map(|event| {
            assert_eq!(event.event, event::MR_CHANGED);
            let changed = event.merge_request.as_ref().expect("which MR");
            assert_eq!((&*changed.host, &*changed.project), (HOST, "acme/platform"));
            let (before, after) = (changed.before.as_deref(), changed.after.as_deref());
            (changed.number, before, after)
        })
        .collect()
}

fn numbers(list: &MergeRequestList) -> Vec<u64> {
    list.merge_requests.iter().map(|mr| mr.number).collect()
}

#[test]
fn unchanged_poll_emits_nothing_and_a_new_approval_emits_one_event() {
    let scene = Scene::start();
    let mut stream = scene.subscribe();
    scene.poll([waiting(1), waiting(2)]);
    let events = scene.events(&mut stream);
    let first = [(1, None, Some("waiting")), (2, None, Some("waiting"))];
    assert_eq!(changes(&events), first);

    scene.poll([waiting(1), waiting(2)]);
    assert_eq!(scene.events(&mut stream), []);

    let list = scene.poll([merge_request(1), waiting(2)]);
    let events = scene.events(&mut stream);
    assert_eq!(changes(&events), [(1, Some("waiting"), Some("ready"))]);
    assert_eq!(list.merge_requests[0].status, "ready");

    let mut renamed = waiting(2);
    renamed.title = "ABC-2 Another title".into();
    scene.poll([merge_request(1), renamed]);
    let events = scene.events(&mut stream);
    assert_eq!(changes(&events), [(2, Some("waiting"), Some("waiting"))]);
}

#[test]
fn only_what_a_client_could_see_is_announced() {
    let scene = Scene::start();
    let mut stream = scene.subscribe();
    scene.poll([merge_request(1)]);

    // Left the lists of the host while it is open there.
    scene.api.has(1, Ok(outcome(MergeRequestState::Open)));
    assert_eq!(numbers(&scene.poll([])), [0; 0]);
    let events = scene.events(&mut stream);
    let seen = [(1, None, Some("ready")), (1, Some("ready"), None)];
    assert_eq!(changes(&events), seen);

    // What becomes of it then is no news. Long after the last look, so that it is looked up.
    let catalog = open_connection(&scene.workspace.path("workpot.db")).expect("catalog");
    let rewind = "UPDATE merge_requests SET asked_at = 0";
    assert_eq!(catalog.execute(rewind, []).expect("rewind"), 1);
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    scene.api.take_looked_up();
    scene.poll([]);
    assert_eq!(scene.api.take_looked_up(), [1]);
    assert_eq!(scene.events(&mut stream), []);
}

#[test]
fn bots_come_last_and_those_that_need_the_user_first() {
    let scene = Scene::start();
    let with = |number: u64, change: fn(&mut MergeRequestInfo)| {
        let mut info = merge_request(number);
        change(&mut info);
        info
    };
    let to_review = |info: &mut MergeRequestInfo| {
        info.roles = Roles::REVIEWER;
        info.own_review = Some(ReviewState::Unreviewed);
        info.author = Some(Author {
            username: "jane".into(),
            bot: Some(false),
        });
        info.approval.approved = Some(false);
        info.approval.left = Some(1);
        info.approval.approved_by = Some(Vec::new());
    };
    let list = scene.poll([
        with(1, |info| info.draft = Some(true)),
        waiting(2),
        merge_request(3),
        with(4, |info| info.updated_at = Some(2_000)),
        with(5, |info| info.pipeline = Some(PipelineState::Failed)),
        with(6, to_review),
        with(7, |info| {
            info.pipeline = Some(PipelineState::Failed);
            info.author = Some(Author {
                username: "renovate".into(),
                bot: Some(true),
            });
        }),
    ]);

    let listed: Vec<_> = list
        .merge_requests
        .iter()
        .map(|mr| (mr.number, mr.status.as_str(), mr.is_from_dependency_bot))
        .collect();
    assert_eq!(
        listed,
        [
            (6, "needs_you", false),
            (5, "failing", false),
            (4, "ready", false),
            (3, "ready", false),
            (2, "waiting", false),
            (1, "draft", false),
            (7, "failing", true),
        ]
    );
    let again = scene.service.client().list_merge_requests().expect("list");
    assert_eq!(again.merge_requests, list.merge_requests);
}

#[test]
fn checkouts_come_with_the_repo_that_they_belong_to() {
    let scene = Scene::start();
    let mut elsewhere = merge_request(3);
    elsewhere.target_project = project("acme/other");
    elsewhere.source_project = Some(project("acme/other"));

    let list = scene.poll([merge_request(1), merge_request(2), elsewhere]);

    let api = scene.path("api");
    let checkouts = |number: u64| {
        let found = list.merge_requests.iter().find(|mr| mr.number == number);
        serde_json::to_value(&found.expect("listed").checkouts).expect("json")
    };
    assert_eq!(checkouts(1), json!([{"path": api, "repo": api}]));
    let linked = scene.path("api-ABC-2");
    assert_eq!(checkouts(2), json!([{"path": linked, "repo": api}]));
    assert_eq!(checkouts(3), json!([]));
    let listed = &list.merge_requests[0];
    assert_eq!(listed.reference, format!("!{}", listed.number));
}

#[test]
fn host_that_is_away_keeps_its_merge_requests_and_says_so() {
    let scene = Scene::start();
    let before = scene.poll([merge_request(1)]);
    let mut stream = scene.subscribe();
    scene.api.answers(Err(RemoteError::Unreachable {
        host: HOST.into(),
        detail: "no such host".into(),
    }));

    let list = scene.refresh();

    assert_eq!(list.merge_requests, before.merge_requests);
    assert_eq!(scene.events(&mut stream), []);
    let status = scene.service.client().status(HANG).expect("status");
    assert_eq!(status.merge_request_hosts.as_ref(), Some(&list.hosts));
    let [host] = &list.hosts[..] else {
        panic!("{:?}", list.hosts);
    };
    assert_eq!((&*host.host, &*host.state), (HOST, "unreachable"));
    assert_eq!(host.last_success_at, before.hosts[0].last_success_at);
    assert!(host.last_success_at.is_some());
}

#[test]
fn host_that_no_repo_is_on_any_more_leaves_the_list() {
    let scene = Scene::start();
    assert_eq!(numbers(&scene.poll([merge_request(1)])), [1]);

    let mut client = scene.service.client();
    client.remove_repo(&scene.path("api")).expect("remove");
    client.sync_local().expect("sync");

    let list = client.list_merge_requests().expect("list");
    assert_eq!(numbers(&list), [0; 0]);
    assert_eq!(list.hosts, []);
}

#[test]
fn host_that_limits_requests_after_its_answer_is_left_alone_as_well() {
    let scene = Scene::start();
    scene.poll([merge_request(1), waiting(2)]);
    scene.api.has(
        1,
        Err(RemoteError::RateLimited {
            host: HOST.into(),
            detail: "slow down".into(),
        }),
    );

    // The first one is missing, and what became of it is not told.
    let list = scene.poll([merge_request(2)]);

    assert_eq!(list.hosts[0].state, "rate_limited");
    let second = list.merge_requests.iter().find(|mr| mr.number == 2);
    assert_eq!(
        second.expect("listed").status,
        "ready",
        "what was told counts"
    );
    // One more request would be an error of the test.
    assert_eq!(scene.refresh().hosts[0].state, "rate_limited");
}
