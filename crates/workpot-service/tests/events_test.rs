#![allow(clippy::disallowed_methods)]

//! The stream of events: what is in it, who gets it, and what happens to a client that does not
//! read. Which writes count as a change is covered by `change_test.rs` of the core.

mod common;
#[path = "../../workpot-core/tests/common/mod.rs"]
mod core_common;

use common::{HANG, RawClient, Service, Workspace, git_repo};
use core_common::{FakeRemoteApi, git_in, gitlab_source, listing_for, make_bare};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use workpot_core::domain::config::ClonePolicy;
use workpot_core::infra::remote_provider::RemoteError;
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_service::protocol::{Event, error_code, event};
use workpot_service::{Client, ClientError, EventStream, Limits};

const SUBSCRIBE: &str = r#"{"protocol":1,"id":1,"method":"events.subscribe"}"#;

/// Canonical, as the catalog stores it.
fn new_repo(workspace: &Workspace, name: &str) -> PathBuf {
    let path = workspace.path(name);
    git_repo(&path);
    path.canonicalize().expect("canonical path")
}

/// The clone `code/<name>` of a bare repo, with one commit on `main`.
fn new_clone(workspace: &Workspace, name: &str) -> PathBuf {
    let upstream = workspace.path("upstream");
    let code = workspace.path("code");
    for directory in [&upstream, &code] {
        fs::create_dir_all(directory).expect("mkdir");
    }
    let bare = make_bare(&upstream, name);
    git_in(&code, &["clone", "-q", text(&bare), name]);
    code.join(name).canonicalize().expect("canonical path")
}

fn text(path: &Path) -> &str {
    path.to_str().expect("utf8")
}

fn subscribe(service: &Service) -> EventStream {
    service.client().subscribe().expect("subscribe")
}

fn next(stream: &mut EventStream) -> Event {
    stream.next_event(HANG).expect("event")
}

/// All events up to now. Runs a sync that does nothing, to know where they end.
fn events_so_far(service: &Service, stream: &mut EventStream) -> Vec<Event> {
    let mut client = service.client();
    assert_eq!(client.sync_remote().expect("no remotes").sources, 0);
    let mut events = Vec::new();
    loop {
        let event = next(stream);
        let is_marker = event.scope.as_deref() == Some("remote");
        if is_marker && event.event == event::SYNC_FINISHED {
            return events;
        }
        if !is_marker {
            events.push(event);
        }
    }
}

fn names(events: &[Event]) -> Vec<&str> {
    events.iter().map(|event| event.event.as_str()).collect()
}

/// Name and repo of every event about a repo.
fn about_repos(events: &[Event]) -> Vec<(&str, &str)> {
    events
        .iter()
        .filter_map(|event| {
            let repo = event.path.as_deref()?.file_name()?.to_str()?;
            Some((event.event.as_str(), repo))
        })
        .collect()
}

#[test]
fn events_have_the_documented_shape() {
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start();
    let mut raw = service.raw();

    let accepted = raw.ask(SUBSCRIBE);
    assert_eq!(accepted, json!({"id": 1, "result": {"seq": 0}}));
    let mut client = service.client();
    client.add_repo(&repo).expect("add");
    client.sync_remote().expect("no remotes");

    let mut events: Vec<Value> = (0..3).map(|_| raw.receive()).collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).expect("clock");
    for event in &mut events {
        let time = event.as_object_mut().expect("object").remove("time");
        let age = now
            .as_secs()
            .abs_diff(time.expect("time").as_u64().expect("seconds"));
        assert!(age <= HANG.as_secs(), "sent {age} s from now");
    }
    assert_eq!(
        events,
        [
            json!({"event": "repo.added", "seq": 1, "path": text(&repo)}),
            json!({"event": "sync.started", "seq": 2, "scope": "remote"}),
            json!({"event": "sync.finished", "seq": 3, "scope": "remote", "ok": true}),
        ]
    );
}

#[test]
fn sync_tells_a_changed_branch_and_is_silent_about_the_same_state() {
    let workspace = Workspace::new();
    let repo = new_clone(&workspace, "sample");
    let service = workspace.start();
    let mut client = service.client();
    let mut stream = subscribe(&service);
    client.add_root(&workspace.path("code")).expect("root");
    let events = events_so_far(&service, &mut stream);
    assert_eq!(
        names(&events),
        [
            event::SYNC_STARTED,
            event::CONFIG_CHANGED,
            event::REPO_ADDED,
            event::REPO_CHANGED,
            event::WORKTREE_CHANGED,
            event::BRANCH_CHANGED,
            event::SYNC_FINISHED
        ]
    );

    client.sync_local().expect("sync");
    let events = events_so_far(&service, &mut stream);
    assert_eq!(names(&events), [event::SYNC_STARTED, event::SYNC_FINISHED]);
    assert_eq!(events[0].scope.as_deref(), Some("local"));
    assert_eq!(events[1].ok, Some(true));

    git_in(&repo, &["branch", "--no-track", "topic"]);
    client.sync_full().expect("sync");
    let events = events_so_far(&service, &mut stream);
    assert_eq!(about_repos(&events), [(event::BRANCH_CHANGED, "sample")]);

    client.switch_branch("sample", "topic").expect("switch");
    let events = events_so_far(&service, &mut stream);
    assert_eq!(
        about_repos(&events),
        [
            (event::REPO_CHANGED, "sample"),
            (event::WORKTREE_CHANGED, "sample")
        ]
    );
}

#[test]
fn failed_sync_says_so_without_the_reason() {
    let workspace = Workspace::new();
    new_repo(&workspace, "code/one");
    fs::write(
        workspace.path("config.toml"),
        format!(
            "watch_roots = [\"{}\"]\n[limits]\nmax_repos = 1\n",
            workspace.path("code").display()
        ),
    )
    .expect("config");
    let service = workspace.start();
    let mut client = service.client();
    client.sync_local().expect("one repo fits");
    new_repo(&workspace, "code/two");
    let mut stream = subscribe(&service);

    client.sync_local().expect_err("two do not");

    let events = events_so_far(&service, &mut stream);
    assert_eq!(names(&events), [event::SYNC_STARTED, event::SYNC_FINISHED]);
    assert_eq!(events[1].ok, Some(false));
}

#[test]
fn all_subscribers_get_the_same_events() {
    let workspace = Workspace::new();
    let repos = [new_repo(&workspace, "one"), new_repo(&workspace, "two")];
    let service = workspace.start();
    let mut early = subscribe(&service);
    let mut client = service.client();

    client.add_repo(&repos[0]).expect("add");
    let mut late = subscribe(&service);
    assert_eq!(late.first_seq(), 1);
    client.add_repo(&repos[1]).expect("add");

    let first = next(&mut early);
    assert_eq!((first.seq, first.path.as_ref()), (1, Some(&repos[0])));
    let second = next(&mut early);
    assert_eq!((second.seq, second.path.as_ref()), (2, Some(&repos[1])));
    assert_eq!(next(&mut late), second);
}

/// Subscribe first, then read the state: whatever is not in it comes as an event. And what an
/// event tells can be read at once.
#[test]
fn nothing_is_missed_between_reading_the_state_and_the_first_event() {
    const REPOS: usize = 40;
    let workspace = Workspace::new();
    let repos: Vec<PathBuf> = (0..REPOS)
        .map(|n| new_repo(&workspace, &format!("repo-{n}")))
        .collect();
    let all: BTreeSet<PathBuf> = repos.iter().cloned().collect();
    let service = &workspace.start();
    let listed = |client: &mut Client| -> BTreeSet<PathBuf> {
        let repos = client.list_repos().expect("list");
        repos.into_iter().map(|repo| repo.path).collect()
    };

    thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let mut client = service.client();
            for repo in &repos {
                client.add_repo(repo).expect("add");
            }
        });
        let followers: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    let mut stream = subscribe(service);
                    let mut client = service.client();
                    let mut known = listed(&mut client);
                    let mut seq = stream.first_seq();
                    while known != all {
                        let event = next(&mut stream);
                        seq += 1;
                        assert_eq!((event.event.as_str(), event.seq), (event::REPO_ADDED, seq));
                        let path = event.path.expect("path");
                        assert!(
                            listed(&mut client).contains(&path),
                            "told before it can be read"
                        );
                        known.insert(path);
                    }
                })
            })
            .collect();
        for follower in followers {
            follower.join().expect("follower");
        }
        writer.join().expect("writer");
    });
}

#[test]
fn stalled_subscriber_loses_events_is_told_and_blocks_nobody() {
    let workspace = Workspace::new();
    // Long paths fill the buffers of the socket sooner.
    let name = ["d".repeat(200), "e".repeat(200), "f".repeat(200)].join("/");
    let repo = new_repo(&workspace, &name);
    let service = workspace.start_with(Limits {
        event_queue_bytes: 4096,
        write_stall_timeout: 10 * HANG,
        ..Limits::default()
    });
    let mut client = service.client();
    client.add_repo(&repo).expect("add");
    // So that the service finds nothing new when it looks at the pinned repo.
    client.sync_local().expect("sync");
    let mut stalled = service.raw();
    let accepted = stalled.ask(SUBSCRIBE);
    let first_seq = accepted["result"]["seq"].as_u64().expect("seq");
    let mut attentive = subscribe(&service);

    let begun = Instant::now();
    const CHANGES: u64 = 1000;
    for change in 0..CHANGES {
        client
            .set_pinned(text(&repo), change % 2 == 0)
            .expect("pin");
        let seq = next(&mut attentive).seq;
        assert_eq!(seq, first_seq + 1 + change, "gets every event");
    }
    assert!(begun.elapsed() < 10 * HANG, "waited for the stalled one");

    let mut seq = first_seq;
    let mut losses = 0;
    while seq < first_seq + CHANGES {
        let event = stalled.receive();
        let next_seq = event["seq"].as_u64().expect("seq");
        if event["event"] == event::LOST {
            assert!(next_seq > seq, "{event}");
            assert_eq!(event.get("path"), None);
            losses += 1;
        } else {
            assert_eq!(event["event"], event::REPO_CHANGED);
            assert_eq!(next_seq, seq + 1, "a gap without events.lost");
        }
        seq = next_seq;
    }
    assert!(losses >= 1);

    client.set_pinned(text(&repo), true).expect("pin");
    let event = stalled.receive();
    assert_eq!(event["event"], event::REPO_CHANGED, "goes on as before");
    assert_eq!(event["seq"], first_seq + 1 + CHANGES);
}

#[test]
fn subscriber_that_never_reads_is_disconnected() {
    let workspace = Workspace::new();
    let service = workspace.start_with(Limits {
        heartbeat_interval: Duration::from_millis(1),
        write_stall_timeout: Duration::from_millis(50),
        max_subscribers: 1,
        ..Limits::default()
    });
    let mut deaf = service.raw();
    deaf.ask(SUBSCRIBE);

    let deadline = Instant::now() + HANG;
    while service.client().subscribe().is_err() {
        assert!(Instant::now() < deadline, "the client was never dropped");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn heartbeats_fill_the_silence_and_repeat_the_last_number() {
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start_with(Limits {
        heartbeat_interval: Duration::from_millis(20),
        ..Limits::default()
    });
    let mut stream = subscribe(&service);
    for _ in 0..2 {
        let heartbeat = next(&mut stream);
        assert_eq!(
            (heartbeat.event.as_str(), heartbeat.seq),
            (event::HEARTBEAT, 0)
        );
    }

    service.client().add_repo(&repo).expect("add");

    let mut events = (0..).map(|_| next(&mut stream));
    let added = events.find(|event| event.event != event::HEARTBEAT);
    assert_eq!(added.expect("event").seq, 1);
    let after = events.next().expect("heartbeat");
    assert_eq!((after.event.as_str(), after.seq), (event::HEARTBEAT, 1));
}

#[test]
fn subscribers_have_places_of_their_own() {
    let workspace = Workspace::new();
    let service = workspace.start_with(Limits {
        max_connections: 1,
        max_subscribers: 2,
        ..Limits::default()
    });
    // Each one is an ordinary connection until it has subscribed.
    let mut subscribers = vec![subscribe(&service), subscribe(&service)];

    let mut third = service.raw();
    let refused = third.ask(SUBSCRIBE);
    assert_eq!(refused["error"]["code"], error_code::TOO_MANY_SUBSCRIBERS);
    let hello = third.ask(r#"{"protocol":1,"id":2,"method":"service.hello"}"#);
    assert_eq!(hello["id"], 2, "still good for other requests");

    // No heartbeat comes before `HANG` is over, and the place of a client that left is free all the
    // same. Not always at once: a process that another test starts holds a copy of the connection
    // until it runs its program.
    drop(subscribers.pop());
    let deadline = Instant::now() + HANG;
    let accepted = loop {
        let answer = third.ask(SUBSCRIBE);
        if answer["error"]["code"] != error_code::TOO_MANY_SUBSCRIBERS {
            break answer;
        }
        assert!(Instant::now() < deadline, "the place was never free");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(accepted["result"]["seq"], 0, "{accepted}");
    service.client().hello().expect("place for a command");
}

#[test]
fn requests_after_the_subscription_are_not_answered() {
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start();
    let mut raw = service.raw();
    let hello = r#"{"protocol":1,"id":2,"method":"service.hello"}"#;
    raw.write(format!("{SUBSCRIBE}\n{hello}\n").as_bytes())
        .expect("write");
    assert_eq!(raw.receive()["id"], 1);

    service.client().add_repo(&repo).expect("add");

    assert_eq!(raw.receive()["event"], event::REPO_ADDED);
}

#[test]
fn subscriber_that_only_ended_its_input_still_gets_events() {
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "sample");
    let service = workspace.start();
    let mut raw = service.raw();
    raw.ask(SUBSCRIBE);
    let stream = raw.reader.get_ref();
    stream
        .shutdown(std::net::Shutdown::Write)
        .expect("end of input");
    let _other = subscribe(&service);

    service.client().add_repo(&repo).expect("add");

    assert_eq!(raw.receive()["event"], event::REPO_ADDED);
}

#[test]
fn whatever_replaces_or_removes_repos_can_be_followed() {
    let workspace = Workspace::new();
    let sample = new_clone(&workspace, "sample");
    new_clone(&workspace, "pruned");
    let gone = new_clone(&workspace, "gone");
    let service = workspace.start();
    let mut client = service.client();
    let code = workspace.path("code");
    client.add_root(&code).expect("root");
    let mut stream = subscribe(&service);
    let mut told = |service: &Service| {
        let events = events_so_far(service, &mut stream);
        let owned = |(name, repo): (&str, &str)| (name.to_string(), repo.to_string());
        let mut told: Vec<_> = about_repos(&events).into_iter().map(owned).collect();
        told.sort();
        (told, names(&events).contains(&event::CATALOG_CHANGED))
    };
    let pair = |name: &str, repo: &str| (name.to_string(), repo.to_string());

    let target = ConvertTarget::Bare;
    client
        .convert_repo(&sample, target, false)
        .expect("convert");
    let converted = client.list_repos().expect("list");
    let bare = converted
        .iter()
        .map(|repo| repo.path.file_name().expect("name").to_str().expect("utf8"))
        .find(|name| !["pruned", "gone"].contains(name))
        .expect("converted repo");
    let expected = vec![
        pair(event::REPO_ADDED, bare),
        pair(event::REPO_REMOVED, "sample"),
    ];
    assert_eq!(told(&service), (expected, false));

    client.remove_repo(&gone).expect("remove");
    let expected = vec![pair(event::REPO_REMOVED, "gone")];
    assert_eq!(told(&service), (expected, false));

    fs::remove_dir_all(code.join("pruned")).expect("delete");
    client.sync_local().expect("sync");
    let (events, _) = told(&service);
    assert!(
        events.contains(&pair(event::REPO_REMOVED, "pruned")),
        "{events:?}"
    );

    client.reset_database().expect("reset");
    assert_eq!(told(&service), (Vec::new(), true));
    client.add_repo(&gone).expect("add");
    let expected = vec![pair(event::REPO_ADDED, "gone")];
    assert_eq!(told(&service), (expected, false), "goes on after the reset");
}

/// A service with the remote source `acme` that lists `names`.
fn service_with_remote(workspace: &Workspace, names: &[&str]) -> (Service, Arc<FakeRemoteApi>) {
    let upstream = workspace.path("upstream");
    fs::create_dir_all(&upstream).expect("mkdir");
    let bares: Vec<PathBuf> = names
        .iter()
        .map(|name| make_bare(&upstream, name))
        .collect();
    let api = Arc::new(FakeRemoteApi::new(vec![Ok(listing_for(names, &bares))]));
    let state = workspace.open_state().with_remote_api(api.clone());
    let service = workspace.serve(state, Limits::default());
    let source = gitlab_source("acme", "acme/platform", &workspace.path("clones"));
    let mut client = service.client();
    client.add_remote(&source).expect("add the source");
    client.sync_remote().expect("index");
    (service, api)
}

#[test]
fn clones_and_their_removal_after_the_upstream_can_be_followed() {
    let workspace = Workspace::new();
    let (service, api) = service_with_remote(&workspace, &["api", "web"]);
    let mut client = service.client();
    let mut stream = subscribe(&service);

    client.clone_repo("api").expect("clone");
    let added = next(&mut stream);
    assert_eq!(
        about_repos(std::slice::from_ref(&added)),
        [(event::REPO_ADDED, "api")]
    );

    let changes = RemotePatch {
        clone_policy: Some(ClonePolicy::Manual),
        prune_removed: Some(true),
        ..RemotePatch::default()
    };
    client.set_remote("acme", changes).expect("prune");
    let missing = "acme/platform/api".to_string();
    api.missing.lock().expect("missing").insert(missing);
    let web = workspace.path("upstream/web.git");
    api.set_listing(Ok(listing_for(&["web"], &[web])));
    client.sync_remote().expect("sync");

    let events: Vec<Event> = (0..4).map(|_| next(&mut stream)).collect();
    assert_eq!(
        names(&events),
        [
            event::CONFIG_CHANGED,
            event::SYNC_STARTED,
            event::REPO_REMOVED,
            event::SYNC_FINISHED
        ]
    );
    assert_eq!(events[2].path, added.path);
}

#[test]
fn events_carry_no_credentials() {
    const SECRET: &str = "s3cr3t";
    let url = format!("https://user:{SECRET}@git.example.com/acme/sample.git");
    let workspace = Workspace::new();
    let repo = new_clone(&workspace, "sample");
    let fetch = workspace.path("fetch.sh");
    fs::write(&fetch, format!("echo 'fatal: {url}' >&2\nexit 1\n")).expect("script");
    fs::write(
        workspace.path("config.toml"),
        format!("fetch = \"/bin/sh {} {{path}}\"\n", fetch.display()),
    )
    .expect("config");
    let (service, api) = service_with_remote(&workspace, &["web"]);
    let mut raw = service.raw();
    raw.ask(SUBSCRIBE);
    let mut client = service.client();

    client.add_repo(&repo).expect("add");
    git_in(&repo, &["remote", "set-url", "origin", &url]);
    api.set_listing(Err(RemoteError::Failed(url.clone())));
    let summary = client.sync_full().expect("failures of a remote are soft");
    assert!(summary.remote.source_errors[0].message.contains(SECRET));
    git_in(&repo, &["branch", "-q", "-M", "renamed"]);
    client.sync_local().expect("sync");
    client.remove_repo(&repo).expect("remove");

    let mut seen = BTreeSet::new();
    while !seen.contains(event::REPO_REMOVED) {
        let event = raw.receive();
        assert!(!event.to_string().contains(SECRET), "{event}");
        seen.insert(event["event"].as_str().expect("name").to_string());
    }
    assert!(seen.contains(event::BRANCH_CHANGED), "{seen:?}");
}

/// Sixty-four clients that only stay connected, all subscribers there can be, and a sync.
#[test]
fn stopping_ends_idle_clients_and_subscribers_at_once_and_waits_for_running_requests() {
    let limits = Limits {
        shutdown_grace: HANG,
        ..Limits::default()
    };
    let workspace = Workspace::new();
    let repo = new_repo(&workspace, "sample");
    let script = workspace.path("fetch.sh");
    fs::write(
        &script,
        "touch \"$1/fetching\"\nwhile [ ! -e \"$1/open\" ]; do sleep 0.02; done\n",
    )
    .expect("script");
    fs::write(
        workspace.path("config.toml"),
        format!(
            "fetch = \"/bin/sh {} {} {{path}}\"\n",
            script.display(),
            workspace.directory.path().display()
        ),
    )
    .expect("config");
    let mut service = workspace.start_with(limits.clone());
    service.client().add_repo(&repo).expect("add");

    let mut subscribers: Vec<EventStream> = (0..limits.max_subscribers)
        .map(|_| subscribe(&service))
        .collect();
    let mut busy = service.client();
    let sync = thread::spawn(move || busy.sync_local());
    let deadline = Instant::now() + HANG;
    while !workspace.path("fetching").exists() {
        assert!(Instant::now() < deadline, "the sync does not fetch");
        thread::sleep(Duration::from_millis(5));
    }
    let mut idle: Vec<RawClient> = (1..limits.max_connections).map(|_| service.raw()).collect();
    let hello = r#"{"protocol":1,"id":1,"method":"service.hello"}"#;
    for client in &mut idle {
        assert_eq!(client.ask(hello)["id"], 1);
    }
    let Err(ClientError::Service(full)) = service.client().hello() else {
        panic!("there must be no place left");
    };
    assert_eq!(full.code, error_code::TOO_MANY_CONNECTIONS);

    let socket = workspace.socket();
    let begun = Instant::now();
    let stop = thread::spawn(move || Client::connect(&socket)?.shut_down());

    for client in &mut idle {
        client.assert_disconnected();
    }
    for stream in &mut subscribers {
        let end = loop {
            match stream.next_event(HANG) {
                Ok(event) => assert_ne!(event.event, event::SYNC_FINISHED),
                Err(end) => break end,
            }
        };
        assert!(matches!(end, ClientError::Disconnected), "{end:?}");
    }
    assert!(begun.elapsed() < Limits::default().shutdown_grace);
    assert!(!sync.is_finished(), "the running request was cut off");
    fs::write(workspace.path("open"), "").expect("open the gate");
    sync.join()
        .expect("thread")
        .expect("the sync ends as always");
    stop.join().expect("thread").expect("stopped");
    service.join();
}

#[test]
fn stopping_does_not_wait_for_a_subscriber_that_never_reads() {
    let workspace = Workspace::new();
    let service = workspace.start_with(Limits {
        heartbeat_interval: Duration::from_micros(10),
        ..Limits::default()
    });
    let mut deaf = service.raw();
    deaf.ask(SUBSCRIBE);
    // Heartbeats fill its buffers, and then the service is stuck sending one.
    let mut other = subscribe(&service);
    for _ in 0..5000 {
        next(&mut other);
    }

    let begun = Instant::now();
    service.stop();

    assert!(begun.elapsed() < Limits::default().shutdown_grace);
}
