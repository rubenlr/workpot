#![allow(clippy::disallowed_methods)]

//! What the user is told after a poll. The notifier only writes down what it would show. How the
//! real ones get the text is covered in the core.

mod common;
#[path = "../../workpot-core/tests/mr_data/mod.rs"]
mod mr_data;

use common::{HANG, Service, Workspace};
use mr_data::{FakeHost, HOST, merge_request, open};
use std::fs;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::domain::config::RemoteProvider;
use workpot_core::domain::merge_request::{
    Author, MergeRequestInfo, PipelineState, ReviewState, Roles,
};
use workpot_core::infra::desktop::{Notification, Notifier, NotifierError};
use workpot_core::infra::remote_provider::{RemoteError, Wanted};
use workpot_service::protocol::notification_state;

#[derive(Default)]
struct FakeDesktop {
    asked: Mutex<Vec<Notification>>,
    behaviour: Mutex<Behaviour>,
}

#[derive(Default, Clone)]
enum Behaviour {
    #[default]
    Shows,
    Fails(NotifierError),
    /// Until it is not wanted any more.
    Hangs,
}

impl FakeDesktop {
    fn behaves(&self, behaviour: Behaviour) {
        *self.behaviour.lock().expect("behaviour") = behaviour;
    }

    fn asked(&self) -> usize {
        self.asked.lock().expect("asked").len()
    }

    /// Title and body of all since the last call.
    fn take(&self) -> Vec<(String, String)> {
        let asked = std::mem::take(&mut *self.asked.lock().expect("asked"));
        asked.into_iter().map(|n| (n.title, n.body)).collect()
    }
}

impl Notifier for FakeDesktop {
    fn show(&self, notification: &Notification, wanted: Wanted<'_>) -> Result<(), NotifierError> {
        self.asked.lock().expect("asked").push(notification.clone());
        let behaviour = self.behaviour.lock().expect("behaviour").clone();
        match behaviour {
            Behaviour::Shows => Ok(()),
            Behaviour::Fails(error) => Err(error),
            Behaviour::Hangs => {
                wait_for("the end of the wait", || !wanted());
                Err(NotifierError::TimedOut("notify-send"))
            }
        }
    }
}

struct Scene {
    workspace: Workspace,
    api: Arc<FakeHost>,
    desktop: Arc<FakeDesktop>,
    service: Option<Service>,
}

impl Scene {
    fn start() -> Self {
        let mut scene = Self {
            workspace: Workspace::new(),
            api: Arc::default(),
            desktop: Arc::default(),
            service: None,
        };
        scene.configure("");
        scene.restart();
        scene
    }

    /// After the first answer, which tells nothing.
    fn with(merge_requests: impl IntoIterator<Item = MergeRequestInfo>) -> Self {
        let scene = Self::start();
        scene.poll(merge_requests);
        scene
    }

    fn configure(&self, extra: &str) {
        let config = format!(
            "{extra}\n[merge_requests]\npoll_seconds = 0\n[[remotes]]\nname = \"acme\"\n\
             provider = \"gitlab\"\nhost = \"{HOST}\"\npath = \"acme\"\nclone_root = \"/tmp/acme\"\n"
        );
        fs::write(self.workspace.path("config.toml"), config).expect("config");
    }

    fn restart(&mut self) {
        self.stop();
        let state = self
            .workspace
            .open_state()
            .with_remote_api(self.api.clone());
        let desktop = self.desktop.clone();
        let service = self
            .workspace
            .serve_with(state, |server| server.with_notifier(desktop));
        self.service = Some(service);
    }

    fn stop(&mut self) {
        if let Some(service) = self.service.take() {
            service.stop();
        }
    }

    fn service(&self) -> &Service {
        self.service.as_ref().expect("runs")
    }

    fn poll(&self, merge_requests: impl IntoIterator<Item = MergeRequestInfo>) {
        self.api.answers(Ok(open(merge_requests)));
        self.refresh();
    }

    fn refresh(&self) {
        let list = self.service().client().refresh_merge_requests();
        list.expect("refresh");
    }

    /// What was shown since the last call. A service that stops first shows what is left, so
    /// nothing can come later.
    fn shown(&mut self) -> Vec<(String, String)> {
        self.restart();
        self.desktop.take()
    }

    /// The links of all that was shown since the last call.
    fn links(&mut self) -> Vec<Option<String>> {
        self.restart();
        let asked = std::mem::take(&mut *self.desktop.asked.lock().expect("asked"));
        asked.into_iter().map(|n| n.url).collect()
    }

    fn state(&self) -> (String, Option<String>) {
        let status = self.service().client().status(HANG).expect("status");
        let told = status.notifications.expect("told");
        (told.state, told.error)
    }

    fn wait_for_state(&self, state: &str) {
        wait_for(state, || self.state().0 == state);
    }
}

fn wait_for(what: &str, mut is_so: impl FnMut() -> bool) {
    let deadline = Instant::now() + HANG;
    while !is_so() {
        assert!(Instant::now() < deadline, "not in time: {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn told(news: &str, number: u64) -> (String, String) {
    let body = format!("ABC-{number} Add a cache (acme/platform)");
    (format!("{news}: !{number}"), body)
}

/// Written by the user. Nobody has approved it yet.
fn own(number: u64) -> MergeRequestInfo {
    let mut info = merge_request(number);
    info.approval.approved = Some(false);
    info.approval.left = Some(1);
    info.approval.approved_by = Some(Vec::new());
    info
}

fn approved(number: u64) -> MergeRequestInfo {
    merge_request(number)
}

fn failed(number: u64) -> MergeRequestInfo {
    let mut info = own(number);
    info.pipeline = Some(PipelineState::Failed);
    info
}

fn by(author: &str, mut info: MergeRequestInfo) -> MergeRequestInfo {
    let username = author.to_string();
    info.author = Some(Author {
        username,
        bot: None,
    });
    info
}

fn to_review(number: u64) -> MergeRequestInfo {
    let mut info = by("jane", own(number));
    info.roles = Roles::REVIEWER;
    info.own_review = Some(ReviewState::Unreviewed);
    info
}

fn assigned(mut info: MergeRequestInfo) -> MergeRequestInfo {
    info.roles = Roles::ASSIGNEE;
    by("jane", info)
}

#[test]
fn approval_failed_pipeline_and_review_request_are_told_once() {
    let mut scene = Scene::with([own(1), own(2)]);

    scene.poll([approved(1), failed(2), to_review(3)]);
    let expected = [
        told("Approved", 1),
        told("Pipeline failed", 2),
        told("Review requested", 3),
    ];
    assert_eq!(scene.shown(), expected);

    // The service is another one by now.
    scene.poll([approved(1), failed(2), to_review(3)]);
    assert_eq!(scene.shown(), []);
}

#[test]
fn click_opens_what_has_happened() {
    let on = |provider, mut info: MergeRequestInfo| {
        info.host.provider = provider;
        info
    };
    let page = |rest: &str| Some(format!("https://{HOST}/{rest}"));
    let tab =
        |number: u64, tab: &str| page(&format!("acme/platform/-/merge_requests/{number}{tab}"));
    let pipeline = page("acme/platform/-/pipelines/7");
    let mut with_page = failed(2);
    with_page.pipeline_url.clone_from(&pipeline);
    for (provider, runs, list) in [
        (
            RemoteProvider::Gitlab,
            "/pipelines",
            "dashboard/merge_requests",
        ),
        (RemoteProvider::Github, "/checks", "pulls"),
    ] {
        let poll = |scene: &Scene, infos: Vec<MergeRequestInfo>| {
            scene.poll(infos.into_iter().map(|info| on(provider, info)));
        };
        let mut scene = Scene::start();
        poll(&scene, vec![own(1), own(2), own(3)]);

        let mut infos = vec![approved(1), with_page.clone(), own(3), to_review(4)];
        poll(&scene, infos.clone());
        assert_eq!(scene.links(), [tab(1, ""), pipeline.clone(), tab(4, "")]);

        infos[2] = failed(3);
        poll(&scene, infos.clone());
        assert_eq!(scene.links(), [tab(3, runs)]);

        infos.extend((5..=8).map(to_review));
        poll(&scene, infos);
        assert_eq!(scene.links(), [page(list)]);
    }
}

#[test]
fn first_answer_tells_nothing_whether_it_is_complete_or_not() {
    for incomplete in [None, Some("single sign-on".to_string())] {
        let mut scene = Scene::start();
        let mut answer = open([approved(1), failed(2), to_review(3)]);
        answer.incomplete = incomplete;
        scene.api.answers(Ok(answer));
        scene.refresh();
        assert_eq!(scene.shown(), []);
    }
}

#[test]
fn news_about_an_assigned_mr_are_told_and_about_one_to_review_only_the_request() {
    let mut scene = Scene::with([assigned(own(1)), to_review(2)]);
    let mut reviewed = to_review(2);
    reviewed.pipeline = Some(PipelineState::Failed);
    reviewed.approval = approved(2).approval;

    scene.poll([assigned(approved(1)), reviewed]);

    assert_eq!(scene.shown(), [told("Approved", 1)]);
}

#[test]
fn dependency_bots_are_silent_and_do_not_count_for_the_summary() {
    let bot = |info| by("Renovate-Bot", info);
    let assigned_bot = |info| {
        let mut info = bot(info);
        info.roles = Roles::ASSIGNEE.and(Roles::REVIEWER);
        info.own_review = Some(ReviewState::Unreviewed);
        info
    };
    let mut scene = Scene::with([own(1), bot(own(2)), bot(own(3))]);

    let from_bots = [
        bot(approved(2)),
        bot(failed(3)),
        assigned_bot(own(4)),
        assigned_bot(failed(5)),
    ];
    scene.poll([approved(1)].into_iter().chain(from_bots));

    assert_eq!(scene.shown(), [told("Approved", 1)]);
}

#[test]
fn what_happened_while_the_host_was_away_is_told_once_and_as_a_summary_if_it_is_much() {
    let mut scene = Scene::with((1..=6).map(own));
    let away = || RemoteError::Unreachable {
        host: HOST.into(),
        detail: "no such host".into(),
    };
    scene.api.answers(Err(away()));
    scene.refresh();
    scene.poll([approved(1), approved(2), failed(3), own(4), own(5), own(6)]);
    assert_eq!(scene.shown().len(), 3, "still told one by one");

    scene.api.answers(Err(away()));
    scene.refresh();
    let news = [approved(4), failed(5), failed(6), to_review(7)];
    scene.poll(
        [approved(1), approved(2), failed(3)]
            .into_iter()
            .chain(news),
    );

    let title = format!("4 changes on {HOST}");
    let body = "Approved: 1, Pipeline failed: 2, Review requested: 1. See workpot mrs";
    assert_eq!(scene.shown(), [(title, body.to_string())]);
}

#[test]
fn news_are_dropped_while_notifications_are_off() {
    let mut scene = Scene::with([own(1), own(2)]);
    // Taken up by the next poll, without a restart.
    scene.configure("[notifications]\nenabled = false");
    scene.poll([approved(1), own(2)]);
    let off = (notification_state::OFF.to_string(), None);
    assert_eq!(scene.state(), off);

    // The thread that shows them has looked at the setting by the end of the service.
    assert_eq!(scene.shown(), []);
    scene.configure("");
    scene.poll([approved(1), approved(2)]);
    assert_eq!(scene.shown(), [told("Approved", 2)]);
}

#[test]
fn title_from_a_host_is_shown_on_one_short_line() {
    let mut scene = Scene::with([own(1), own(2)]);
    let mut hostile = approved(1);
    hostile.title = "--help \"q\" \\n\n<b>a</b>\u{1b}[31m \u{202e}x".into();
    let mut long = approved(2);
    long.title = "x".repeat(5000);

    scene.poll([hostile, long]);

    let shown = scene.shown();
    assert_eq!(shown[0].1, "--help \"q\" \\n <b>a</b> x (acme/platform)");
    assert_eq!(shown[1].1, format!("{}… (acme/platform)", "x".repeat(119)));
}

#[test]
fn notifier_that_fails_is_shown_in_the_status_until_it_works_again() {
    let scene = Scene::with([own(1), own(2), own(3)]);
    assert_eq!(scene.state(), (notification_state::PENDING.into(), None));

    let error = NotifierError::Missing("notify-send");
    scene.desktop.behaves(Behaviour::Fails(error.clone()));
    scene.poll([approved(1), approved(2), own(3)]);
    wait_for("both", || scene.desktop.asked() == 2);
    scene.wait_for_state(notification_state::FAILED);
    assert_eq!(scene.state().1, Some(error.to_string()));
    let status = scene.service().client().status(HANG).expect("status");
    assert_eq!(status.problems, [], "a server has no desktop");

    scene.desktop.behaves(Behaviour::Shows);
    scene.poll([approved(1), approved(2), approved(3)]);
    scene.wait_for_state(notification_state::OK);
    assert_eq!(scene.state().1, None);
    // Those that failed are not tried again.
    assert_eq!(scene.desktop.asked(), 3);
}

#[test]
fn after_one_that_was_not_shown_in_time_the_others_are_left_out() {
    let mut scene = Scene::with([own(1), own(2)]);
    let error = NotifierError::TimedOut("notify-send");
    scene.desktop.behaves(Behaviour::Fails(error));
    scene.poll([approved(1), approved(2)]);
    assert_eq!(scene.shown(), [told("Approved", 1)]);
}

#[test]
fn notifier_that_hangs_delays_neither_polls_nor_a_reset_nor_the_end() {
    let mut scene = Scene::with([own(1), own(2)]);
    scene.desktop.behaves(Behaviour::Hangs);
    scene.poll([approved(1), approved(2)]);
    wait_for("the first one", || scene.desktop.asked() == 1);

    let begin = Instant::now();
    scene.poll([failed(1), approved(2)]);
    let reset = scene.service().client().reset_database();
    reset.expect("reset");
    scene.stop();

    assert!(begin.elapsed() < HANG / 4, "{:?}", begin.elapsed());
    assert_eq!(scene.desktop.asked(), 1, "the others would hang as well");
}
