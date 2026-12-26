//! With a clock that the tests control and hosts that do as they are told.

use super::*;
use crate::client::Client;
use crate::scheduler::tests::{Env, HANG, wait_for};
use std::collections::BTreeSet;
use std::time::Instant;
use workpot_core::domain::config::{GitProtocol, RemoteSource};
use workpot_core::domain::merge_request::OpenMergeRequests;
use workpot_core::infra::remote_provider::{RemoteApi, RemoteError, RemoteRepoInfo, Wanted};

const ONE: &str = "one.example.com";
const OTHER: &str = "other.example.com";

#[derive(Clone, Copy)]
enum Answer {
    Nothing,
    Away,
    TooMany,
    /// Until it is not wanted any more, or gets another answer.
    Never,
    LoggedOut,
    Bug,
}

/// All that these hosts are asked for is written down. None has an MR.
#[derive(Default)]
struct Hosts {
    answers: Mutex<BTreeMap<String, Answer>>,
    logins: Mutex<BTreeSet<String>>,
    polls: Mutex<Vec<String>>,
    looks: Mutex<Vec<String>>,
}

impl Hosts {
    fn with_logins(names: &[&str]) -> Arc<Self> {
        let hosts = Self::default();
        for name in names {
            hosts.log_in(name);
        }
        Arc::new(hosts)
    }

    fn log_in(&self, name: &str) {
        self.logins.lock().expect("logins").insert(name.into());
    }

    fn answers(&self, name: &str, answer: Answer) {
        self.answers
            .lock()
            .expect("answers")
            .insert(name.into(), answer);
    }

    fn answer_of(&self, name: &str) -> Answer {
        let answers = self.answers.lock().expect("answers");
        answers.get(name).copied().unwrap_or(Answer::Nothing)
    }

    fn polls_of(&self, name: &str) -> usize {
        let polls = self.polls.lock().expect("polls");
        polls.iter().filter(|polled| *polled == name).count()
    }

    fn looks(&self) -> usize {
        self.looks.lock().expect("looks").len()
    }
}

impl RemoteApi for Hosts {
    fn list_repos(
        &self,
        _: &RemoteSource,
        _: Wanted<'_>,
    ) -> std::result::Result<Vec<RemoteRepoInfo>, RemoteError> {
        unreachable!("no sync runs")
    }

    fn repo_exists(
        &self,
        _: &RemoteSource,
        _: &str,
        _: Wanted<'_>,
    ) -> std::result::Result<bool, RemoteError> {
        unreachable!("no sync runs")
    }

    fn cli_git_protocol(&self, _: &RemoteSource) -> Option<GitProtocol> {
        None
    }

    fn has_login(
        &self,
        host: &RemoteHost,
        _: bool,
        _: Wanted<'_>,
    ) -> std::result::Result<bool, RemoteError> {
        self.looks.lock().expect("looks").push(host.host.clone());
        Ok(self.logins.lock().expect("logins").contains(&host.host))
    }

    fn open_merge_requests(
        &self,
        host: &RemoteHost,
        wanted: Wanted<'_>,
    ) -> std::result::Result<OpenMergeRequests, RemoteError> {
        let name = &host.host;
        self.polls.lock().expect("polls").push(name.clone());
        let (host, detail) = (name.clone(), "test".to_string());
        match self.answer_of(name) {
            Answer::Nothing => {}
            Answer::Away => return Err(RemoteError::Unreachable { host, detail }),
            Answer::TooMany => return Err(RemoteError::RateLimited { host, detail }),
            Answer::LoggedOut => {
                let cli = "glab".to_string();
                return Err(RemoteError::NotAuthenticated { cli, host });
            }
            Answer::Never => {
                wait_for("the end of the wait", || {
                    !wanted() || !matches!(self.answer_of(name), Answer::Never)
                });
                if !wanted() {
                    return Err(RemoteError::Failed("stopped".into()));
                }
            }
            Answer::Bug => panic!("a bug that this host causes"),
        }
        Ok(OpenMergeRequests {
            user: "me".into(),
            merge_requests: Vec::new(),
            incomplete: None,
        })
    }
}

fn config(poll_seconds: u32, hosts: &[&str]) -> String {
    let mut text = format!(
        "watch_roots = []\n[service]\nfull_sync_minutes = 0\n\
         [merge_requests]\npoll_seconds = {poll_seconds}\n"
    );
    for host in hosts {
        text.push_str(&format!(
            "[[remotes]]\nname = \"{host}\"\nprovider = \"gitlab\"\nhost = \"{host}\"\n\
             path = \"acme\"\nclone_root = \"/tmp/{host}\"\n"
        ));
    }
    text
}

struct Scene {
    env: Env,
    hosts: Arc<Hosts>,
}

impl Scene {
    fn start(poll_seconds: u32, hosts: Arc<Hosts>) -> Self {
        Self::start_at(Duration::from_secs(60_000), poll_seconds, hosts)
    }

    /// `up` is for how long the machine has been running.
    fn start_at(up: Duration, poll_seconds: u32, hosts: Arc<Hosts>) -> Self {
        let names = [ONE, OTHER];
        let mut env = Env::with_api(&config(poll_seconds, &names), hosts.clone());
        env.set_clock(up);
        env.start();
        let scene = Self { env, hosts };
        scene.settle();
        scene
    }

    /// Once this returns, everything that is due was polled, except hosts that never answer.
    fn settle(&self) {
        let poller = &self.env.background.mrs;
        for _ in 0..3 {
            self.env.background.wake();
            wait_for("idle threads", || {
                let is_busy = poller.hosts().iter().any(|(name, poll)| {
                    poll.is_running && !matches!(self.hosts.answer_of(name), Answer::Never)
                });
                !is_busy && poller.alarm.is_empty()
            });
        }
    }

    /// In steps, because a service that is awake looks at the clock often.
    fn pass(&self, seconds: u64) {
        let mut left = seconds;
        loop {
            let step = left.min(30);
            self.env.pass(Duration::from_secs(step));
            self.settle();
            left -= step;
            if left == 0 {
                return;
            }
        }
    }

    fn sleep(&self, seconds: u64) {
        self.env.pass(Duration::from_secs(seconds));
        self.settle();
    }

    /// Lets the time pass second by second, and returns after which ones `name` was polled.
    fn polls_within(&self, name: &str, seconds: u64) -> Vec<u64> {
        let mut polls = Vec::new();
        for second in (30..=seconds).step_by(30) {
            let before = self.hosts.polls_of(name);
            self.pass(30);
            polls.extend(vec![second; self.hosts.polls_of(name) - before]);
        }
        polls
    }

    fn host(&self, name: &str) -> MergeRequestHost {
        let list = self.env.client().list_merge_requests().expect("list");
        list.hosts
            .into_iter()
            .find(|host| host.host == name)
            .expect("in the list")
    }

    fn refresh(&self) {
        let list = self.env.client().refresh_merge_requests();
        assert_eq!(list.expect("refresh").hosts.len(), 2);
        self.settle();
    }

    fn wait_for_poll(&self, name: &str) {
        wait_for("the poll", || self.hosts.polls_of(name) > 0);
    }
}

#[test]
fn each_host_is_polled_at_the_start_and_then_regularly() {
    let scene = Scene::start(90, Hosts::with_logins(&[ONE, OTHER]));
    assert_eq!(scene.hosts.polls_of(ONE), 1);
    let host = scene.host(ONE);
    assert_eq!((host.state.as_str(), host.error), ("ok", None));
    assert_eq!(host.provider.as_deref(), Some("gitlab"));
    assert!(host.last_success_at.is_some() && host.next_attempt_at.is_some());

    assert_eq!(scene.polls_within(ONE, 300), [90, 180, 270]);
    assert_eq!(scene.hosts.polls_of(OTHER), 4);

    // One poll makes up for all that were missed, once the network is back.
    scene.sleep(100_000);
    assert_eq!(scene.hosts.polls_of(ONE), 4);
    assert_eq!(scene.polls_within(ONE, 90), [60]);
    // Not for somebody who asks.
    scene.sleep(100_000);
    scene.refresh();
    assert_eq!(scene.hosts.polls_of(ONE), 6);
}

/// There may be no network yet.
#[test]
fn first_poll_waits_until_the_machine_runs_for_a_minute() {
    let up = Duration::from_secs(10);
    let scene = Scene::start_at(up, 90, Hosts::with_logins(&[ONE, OTHER]));
    assert_eq!(scene.hosts.polls_of(ONE), 0);
    assert_eq!(scene.polls_within(ONE, 60), [60]);
}

#[test]
fn waits_grow_with_each_failure_and_are_normal_again_after_a_success() {
    let hosts = Hosts::with_logins(&[ONE, OTHER]);
    hosts.answers(ONE, Answer::Away);
    let scene = Scene::start(90, hosts);
    assert_eq!(scene.host(ONE).state, "unreachable");

    // 3, 6, 12 and then 15 minutes after the one before.
    let expected = [180, 540, 1260, 2160, 3060];
    assert_eq!(scene.polls_within(ONE, 3060), expected);
    // The other one has no wait of its own.
    assert_eq!(scene.hosts.polls_of(OTHER), 1 + 3060 / 90);
    let host = scene.host(ONE);
    assert_eq!(host.last_success_at, None);
    assert!(host.error.expect("reason").contains("cannot be reached"));

    scene.hosts.answers(ONE, Answer::Nothing);
    assert_eq!(scene.polls_within(ONE, 1080), [900, 990, 1080]);
    let host = scene.host(ONE);
    assert_eq!((host.state.as_str(), host.error), ("ok", None));
}

#[test]
fn host_that_never_answers_delays_neither_another_one_nor_the_end() {
    let hosts = Hosts::with_logins(&[ONE, OTHER]);
    hosts.answers(ONE, Answer::Never);
    let mut scene = Scene::start(90, hosts);
    scene.wait_for_poll(ONE);

    assert_eq!(scene.polls_within(OTHER, 270), [90, 180, 270]);
    assert_eq!(scene.hosts.polls_of(ONE), 1, "still the first one");
    assert_eq!(scene.host(ONE).state, "pending");

    let begin = Instant::now();
    scene.env.stop();
    assert!(begin.elapsed() < Duration::from_secs(4), "waited for it");
}

#[test]
fn reset_does_not_wait_for_a_host() {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::Never);
    let scene = Scene::start(90, hosts);
    scene.wait_for_poll(ONE);

    let begin = Instant::now();
    scene.env.client().reset_database().expect("reset");
    assert!(begin.elapsed() < HANG / 2, "waited for the host");

    // It made way, and starts again without being a failure.
    wait_for("the next try", || scene.hosts.polls_of(ONE) > 1);
    assert_eq!(scene.host(ONE).state, "pending");
}

#[test]
fn refresh_does_not_wait_until_an_unreachable_host_is_due() {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::Away);
    let scene = Scene::start(90, hosts);

    for polls in 2..6 {
        scene.refresh();
        assert_eq!(scene.hosts.polls_of(ONE), polls);
    }
    // Trying it many times has not made the next wait longer.
    assert_eq!(scene.polls_within(ONE, 180), [180]);

    scene.hosts.answers(ONE, Answer::Nothing);
    scene.refresh();
    assert_eq!(scene.host(ONE).state, "ok");
    assert_eq!(scene.polls_within(ONE, 90), [90]);
}

#[test]
fn host_that_limits_requests_is_left_alone_also_by_a_refresh() {
    let hosts = Hosts::with_logins(&[ONE, OTHER]);
    hosts.answers(ONE, Answer::TooMany);
    let scene = Scene::start(90, hosts);

    scene.refresh();
    assert_eq!(scene.hosts.polls_of(ONE), 1);
    assert_eq!(scene.hosts.polls_of(OTHER), 2);
    assert_eq!(scene.host(ONE).state, "rate_limited");

    assert_eq!(scene.polls_within(ONE, 180), [180]);
}

#[test]
fn refresh_joins_a_poll_that_runs() {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::Never);
    let scene = Scene::start(90, hosts);
    scene.wait_for_poll(ONE);

    thread::scope(|scope| {
        let waiting = [(); 2].map(|()| scope.spawn(|| scene.refresh()));
        // Another host does not have to be waited for by whoever only wants to know.
        assert_eq!(scene.host(ONE).state, "pending");
        thread::sleep(Duration::from_millis(50));
        assert!(!waiting[0].is_finished());
        scene.hosts.answers(ONE, Answer::Nothing);
        for thread in waiting {
            thread.join().expect("refresh");
        }
    });
    assert_eq!(scene.host(ONE).state, "ok");
    assert!(scene.hosts.polls_of(ONE) <= 3);
}

#[test]
fn without_polling_only_a_refresh_asks() {
    let scene = Scene::start(0, Hosts::with_logins(&[ONE]));
    assert_eq!(scene.polls_within(ONE, 300), Vec::<u64>::new());
    assert_eq!(scene.hosts.looks(), 0);
    let host = scene.host(ONE);
    assert_eq!(
        (host.state.as_str(), host.next_attempt_at),
        ("pending", None)
    );

    scene.refresh();
    assert_eq!(scene.hosts.polls_of(ONE), 1);
    assert_eq!(scene.polls_within(ONE, 300), Vec::<u64>::new());

    // Edited while the service runs, and taken up without a restart.
    let edited = config(30, &[ONE, OTHER]);
    std::fs::write(scene.env.path("config.toml"), edited).expect("config");
    scene.pass(0);
    wait_for("the edit", || {
        let config = scene.env.client().config().expect("config");
        config.merge_requests.poll_seconds == 30
    });
    scene.pass(0);
    assert_eq!(scene.hosts.polls_of(ONE), 2);
    assert_eq!(scene.polls_within(ONE, 90), [30, 60, 90]);
}

#[test]
fn host_without_a_login_is_never_asked_until_there_is_one() {
    let scene = Scene::start(90, Hosts::with_logins(&[ONE]));
    let looks = || {
        let looks = scene.hosts.looks.lock().expect("looks");
        looks.iter().filter(|name| *name == OTHER).count()
    };
    assert_eq!(looks(), 1);

    scene.pass(270);
    assert_eq!(looks(), 1, "needs a program each time");
    scene.pass(30);
    assert_eq!(looks(), 2);
    scene.refresh();
    assert_eq!(looks(), 3);
    assert_eq!(scene.hosts.polls_of(OTHER), 0);
    assert_eq!(scene.host(OTHER).state, "no_login");

    scene.hosts.log_in(OTHER);
    scene.pass(300);
    assert_eq!(scene.hosts.polls_of(OTHER), 1);
    assert_eq!(scene.host(OTHER).state, "ok");

    scene.hosts.logins.lock().expect("logins").clear();
    let before = scene.hosts.polls_of(ONE);
    scene.pass(90);
    assert_eq!(scene.hosts.polls_of(ONE), before);
    assert_eq!(scene.host(ONE).state, "no_login");
}

#[test]
fn bug_in_one_poll_is_a_failure_of_that_host() {
    let hosts = Hosts::with_logins(&[ONE, OTHER]);
    hosts.answers(ONE, Answer::Bug);
    let scene = Scene::start(90, hosts);

    assert_eq!(scene.host(ONE).state, "failed");
    assert_eq!(scene.host(OTHER).state, "ok");
    scene.hosts.answers(ONE, Answer::Nothing);
    assert_eq!(scene.polls_within(ONE, 180), [180]);
    assert_eq!(scene.host(ONE).state, "ok");
}

#[test]
fn wait_after_a_failure_survives_a_restart() {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::TooMany);
    let mut scene = Scene::start(90, hosts);
    wait_for("the plan", || {
        let state = scene.env.open_state();
        let records = state.merge_request_hosts().expect("hosts");
        records
            .iter()
            .any(|record| record.next_attempt_at.is_some())
    });
    scene.env.stop();

    let records = scene.env.open_state().merge_request_hosts();
    let record = records.expect("hosts").remove(0);
    let now = Duration::from_secs(10_000);
    let poll = HostPoll::resume(Some(&record), now);

    assert!(poll.is_limited(now + Duration::from_secs(150)));
    assert!(!poll.is_limited(now + Duration::from_secs(181)));
}

/// Neither a clock that somebody has set nor one that begins anew makes a wait longer.
#[test]
fn waits_from_before_are_never_longer_than_they_were() {
    let minute = Duration::from_secs(60);
    let unix = unix_now();
    for (failed_at, next, now) in [
        (unix + 9_000_000, unix + 9_000_600, 1000 * minute),
        (unix - 60, unix + 540, minute / 6),
        (unix, unix + 9_000_000, 1000 * minute),
    ] {
        let poll = HostPoll::resume(Some(&stored_failure(failed_at, next)), now);
        let due = poll.due(minute).expect("not at once");
        assert!(due <= now + LONGEST_FAILURE_WAIT, "{due:?}");
    }
    // Soon after the machine has started, with a wait that has ended and one that has not.
    let now = Duration::from_secs(40);
    let past = HostPoll::resume(Some(&stored_failure(unix - 9_000, unix - 8_100)), now);
    assert_eq!(past.due(minute), None);
    let current = HostPoll::resume(Some(&stored_failure(unix - 800, unix + 100)), now);
    let due = current.due(minute).expect("not at once");
    assert!(due > now && due <= now + 2 * minute, "{due:?}");
}

/// A record as the core stores it, but with these times.
fn stored_failure(failed_at: i64, next_attempt_at: i64) -> HostRecord {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::Away);
    let env = Env::with_api("watch_roots = []\n", hosts.clone());
    let state = env.open_state().with_remote_api(hosts);
    let host = RemoteHost {
        provider: RemoteProvider::Gitlab,
        host: ONE.into(),
    };
    state
        .refresh_merge_requests(&host, &|| true)
        .expect_err("unreachable");
    let mut record = state.merge_request_hosts().expect("hosts").remove(0);
    record.last_error_at = Some(failed_at);
    record.next_attempt_at = Some(next_attempt_at);
    record
}

#[test]
fn client_that_leaves_does_not_end_the_poll() {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::Never);
    let scene = Scene::start(90, hosts);
    scene.wait_for_poll(ONE);
    let socket = scene.env.path("s.sock");
    let is_asked = || {
        let hosts = scene.env.background.mrs.hosts();
        hosts.values().any(|poll| poll.is_asked_for)
    };
    {
        use std::io::Write;
        let mut stream = std::os::unix::net::UnixStream::connect(&socket).expect("connect");
        let request = r#"{"protocol":1,"id":1,"method":"mrs.refresh"}"#;
        writeln!(stream, "{request}").expect("send");
        wait_for("the request", is_asked);
    }

    scene.hosts.answers(ONE, Answer::Nothing);
    scene.settle();

    assert_eq!(scene.host(ONE).state, "ok");
    Client::connect(&socket).expect("still there");
}

#[test]
fn new_login_after_a_rejected_one_is_found_within_five_minutes() {
    let hosts = Hosts::with_logins(&[ONE]);
    hosts.answers(ONE, Answer::LoggedOut);
    let scene = Scene::start(90, hosts);
    assert_eq!(scene.host(ONE).state, "no_login");

    assert_eq!(scene.polls_within(ONE, 1080), [180, 480, 780, 1080]);
}

#[test]
fn hosts_are_asked_again_after_a_reset() {
    let scene = Scene::start(3600, Hosts::with_logins(&[ONE]));
    assert_eq!(scene.hosts.polls_of(ONE), 1);

    scene.env.client().reset_database().expect("reset");
    scene.settle();

    assert_eq!(scene.hosts.polls_of(ONE), 2);
}
