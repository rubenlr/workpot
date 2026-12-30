//! What stays of the answers of a host, and what is told about them. All data is invented.

#![allow(clippy::disallowed_methods)]

mod mr_data;

use mr_data::{FakeHost, HOST, host, merge_request, open, open_state, outcome, project};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use workpot_core::domain::merge_request::{
    Approval, MergeRequestInfo, MergeRequestState, MergeStatus, OpenMergeRequests, PipelineState,
    ReviewState, Roles,
};
use workpot_core::infra::remote_provider::{RemoteError, RemoteErrorKind};
use workpot_core::services::merge_requests::{
    HostRecord, HostRefresh, MAX_LOOKUPS, MergeRequestChange, MergeRequestEntry, News,
};
use workpot_core::services::mr_status::MrStatus::{self, Draft, Failing, NeedsYou, Ready, Waiting};
use workpot_core::{AppState, WorkpotError};

const NOTHING_ASKED: [u64; 0] = [];

struct Scene {
    dir: tempfile::TempDir,
    api: Arc<FakeHost>,
    state: AppState,
}

impl Scene {
    /// Nothing was asked yet.
    fn empty() -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let api = Arc::new(FakeHost::default());
        let state = open_state(dir.path(), api.clone());
        Self { dir, api, state }
    }

    /// The first answer had these.
    fn with(merge_requests: impl IntoIterator<Item = MergeRequestInfo>) -> Self {
        let scene = Self::empty();
        let refresh = scene.poll(open(merge_requests));
        assert!(refresh.is_baseline);
        scene
    }

    fn poll(&self, answer: OpenMergeRequests) -> HostRefresh {
        self.api.answers(Ok(answer));
        let refresh = self.state.refresh_merge_requests(&host(), &|| true);
        refresh.expect("refresh")
    }

    fn entries(&self) -> Vec<MergeRequestEntry> {
        self.state.merge_requests().expect("read")
    }

    /// The only MR that is stored.
    fn stored(&self) -> MergeRequestInfo {
        let [entry] = self.entries().try_into().expect("one");
        entry.merge_request.info
    }

    /// Number and status of each.
    fn statuses(&self) -> Vec<(u64, Option<MrStatus>)> {
        let entries = self.entries().into_iter();
        entries
            .map(|entry| (entry.merge_request.info.number, entry.status))
            .collect()
    }

    fn host(&self) -> HostRecord {
        let hosts = self.state.merge_request_hosts().expect("hosts");
        let [record] = hosts.try_into().expect("one");
        record
    }

    fn sql(&self, sql: &str) -> usize {
        let run = |conn: &rusqlite::Connection| Ok(conn.execute(sql, [])?);
        self.state.db().with_write(run).expect("sql")
    }
}

/// The only change of `refresh`.
fn only_change(refresh: HostRefresh) -> MergeRequestChange {
    let [change] = refresh.changes.try_into().expect("one change");
    change
}

fn changed(number: u64, edit: impl FnOnce(&mut MergeRequestInfo)) -> MergeRequestInfo {
    let mut info = merge_request(number);
    edit(&mut info);
    info
}

fn to_review(number: u64) -> MergeRequestInfo {
    changed(number, |mr| {
        mr.roles = Roles::REVIEWER;
        mr.own_review = Some(ReviewState::Unreviewed);
    })
}

fn incomplete(merge_requests: impl IntoIterator<Item = MergeRequestInfo>) -> OpenMergeRequests {
    OpenMergeRequests {
        incomplete: Some("single sign-on".into()),
        ..open(merge_requests)
    }
}

fn unreachable() -> RemoteError {
    RemoteError::Unreachable {
        host: HOST.into(),
        detail: "no such host".into(),
    }
}

fn not_found() -> RemoteError {
    RemoteError::NotFound("acme/platform!1".into())
}

#[test]
fn every_fact_survives_also_unknown_and_hostile_ones() {
    let full = changed(1, |mr| {
        mr.title = "'); DROP TABLE merge_requests; -- \"%s\" {} \u{1b}[31m\n\u{fc}".into();
        mr.source_branch = "feature/'x'-\u{e9}\u{4e16}".into();
        mr.source_project = Some(project("jane/platform"));
        mr.roles = Roles::ASSIGNEE.and(Roles::REVIEWER);
        mr.approval.approved_by = Some(vec!["a \"b\"".into(), "c,d".into()]);
        mr.own_review = Some(ReviewState::Other("SEEN".into()));
        mr.pipeline = Some(PipelineState::Other("success".into()));
        mr.merge_status = Some(MergeStatus::Other("POLICY".into()));
        mr.state = MergeRequestState::Other("odd".into());
        mr.open_discussions = Some(true);
        mr.merged_at = Some(5);
    });
    let bare = changed(2, |mr| {
        mr.target_project.web_url = None;
        mr.draft = None;
        mr.source_project = None;
        mr.head_commit = None;
        mr.author = None;
        mr.approval = Approval::default();
        mr.changes_requested = None;
        mr.pipeline = None;
        mr.merge_status = None;
        mr.conflicts = None;
        mr.updated_at = None;
    });
    let scene = Scene::with([full.clone(), bare.clone()]);

    let reopened = open_state(scene.dir.path(), scene.api.clone());
    for state in [&scene.state, &reopened] {
        let stored = state.merge_requests().expect("read").into_iter();
        let infos: Vec<_> = stored.map(|entry| entry.merge_request.info).collect();
        assert_eq!(infos, [full.clone(), bare.clone()]);
    }
}

#[test]
fn value_from_a_newer_version_does_not_break_reading() {
    let scene = Scene::with([merge_request(1), merge_request(2)]);
    let newer = "UPDATE merge_requests SET merge_status = 'needs_magic', pipeline = 'other:X',
                 approved_by = 'not json' WHERE number = 1";
    assert_eq!(scene.sql(newer), 1);
    let unknown_provider = "UPDATE merge_requests SET provider = 'forge' WHERE number = 2";
    assert_eq!(scene.sql(unknown_provider), 1);

    let stored = scene.stored();

    let expected = MergeStatus::Other("needs_magic".into());
    assert_eq!(stored.merge_status, Some(expected));
    assert_eq!(stored.pipeline, Some(PipelineState::Other("X".into())));
    assert_eq!(stored.approval.approved_by, None);
}

#[test]
fn same_answer_again_is_no_change_but_a_new_time() {
    let scene = Scene::with([merge_request(1)]);
    scene.sql("UPDATE merge_requests SET fetched_at = 1");

    let commented = changed(1, |mr| mr.updated_at = Some(9_999));
    let other_pipeline = changed(1, |mr| {
        mr.pipeline_url = Some(format!("https://{HOST}/acme/platform/-/pipelines/8"));
    });
    for again in [merge_request(1), other_pipeline, commented] {
        let refresh = scene.poll(open([again]));
        assert_eq!(refresh.changes, []);
        assert!(!refresh.is_baseline);
    }

    let entry = scene.entries().remove(0).merge_request;
    assert!(entry.fetched_at > 1);
    assert_eq!(entry.info.updated_at, Some(9_999));
}

#[test]
fn order_of_the_approvals_is_no_change() {
    let approved_by = |people: [&str; 2]| {
        let people = people.map(String::from).to_vec();
        changed(1, |mr| mr.approval.approved_by = Some(people))
    };
    let scene = Scene::with([approved_by(["jane", "joe"])]);
    assert_eq!(scene.poll(open([approved_by(["joe", "jane"])])).changes, []);
}

#[test]
fn change_has_both_statuses_and_the_new_facts() {
    let waits = |mr: &mut MergeRequestInfo| {
        mr.approval.approved = Some(false);
        mr.approval.approved_by = Some(Vec::new());
        mr.merge_status = Some(MergeStatus::NotApproved);
    };
    let scene = Scene::empty();
    let first = only_change(scene.poll(open([changed(1, waits)])));
    assert_eq!((first.before, first.after), (None, Some(Waiting)));

    let approved = only_change(scene.poll(open([merge_request(1)])));
    assert_eq!(approved.merge_request, merge_request(1));
    assert_eq!(
        (approved.before, approved.after),
        (Some(Waiting), Some(Ready))
    );
    let news = News {
        approved: true,
        ..News::default()
    };
    assert_eq!(approved.news, news);

    let renamed = only_change(scene.poll(open([changed(1, |mr| mr.title = "New".into())])));
    assert_eq!((renamed.before, renamed.after), (Some(Ready), Some(Ready)));
    assert_eq!(renamed.news, News::default());
}

fn approval(approved: bool, people: &[&str]) -> MergeRequestInfo {
    changed(1, |mr| {
        mr.approval.approved = Some(approved);
        mr.approval.approved_by = Some(people.iter().map(|who| (*who).into()).collect());
    })
}

#[test]
fn approval_is_news_once_enough_people_have_given_one() {
    let scene = Scene::with([approval(true, &[])]);
    let is_news = |answer| only_change(scene.poll(open([answer]))).news.approved;
    assert!(!is_news(approval(false, &["jane"])));
    assert!(is_news(approval(true, &["jane"])));
    assert!(!is_news(approval(true, &["jane", "joe"])));
}

#[test]
fn approval_that_the_user_gave_is_no_news() {
    // Who had approved while it was not enough, who has when it is, and whether that is news.
    let cases: [(&[&str], &[&str], bool); 7] = [
        (&[], &["me"], false),
        (&[], &["Me"], false),
        (&["jane"], &["jane", "me"], false),
        (&["me"], &["me", "jane"], true),
        (&[], &["me", "jane"], true),
        // Fewer are required now.
        (&["me"], &["me"], false),
        (&["me", "jane"], &["me", "jane"], true),
    ];
    for (before, now, expected) in cases {
        let scene = Scene::with([approval(false, before)]);
        let change = only_change(scene.poll(open([approval(true, now)])));
        assert_eq!(change.news.approved, expected, "{before:?} -> {now:?}");

        let later = scene.poll(open([approval(true, &["me", "jane", "joe"])]));
        assert!(later.changes.iter().all(|change| !change.news.approved));
    }
}

#[test]
fn approval_that_nobody_had_to_give_is_no_news() {
    let scene = Scene::with([changed(1, |mr| mr.approval.approved = Some(false))]);
    let none_needed = changed(1, |mr| mr.approval.approved_by = Some(Vec::new()));
    assert!(!only_change(scene.poll(open([none_needed]))).news.approved);
}

#[test]
fn pipeline_failure_is_news_once_for_each_commit() {
    let with = |pipeline: PipelineState, commit: &str| {
        changed(1, |mr| {
            mr.pipeline = Some(pipeline);
            mr.head_commit = Some(commit.repeat(40));
        })
    };
    use PipelineState::{Failed, InProgress};
    let scene = Scene::with([merge_request(1)]);
    let is_news = |answer: MergeRequestInfo| {
        let refresh = scene.poll(open([answer]));
        refresh.changes.iter().any(|c| c.news.pipeline_failed)
    };
    assert!(is_news(with(Failed, "1")));
    assert!(!is_news(with(Failed, "1")));
    assert!(is_news(with(Failed, "2")));
    assert!(!is_news(with(InProgress, "2")));
    assert!(is_news(with(Failed, "2")));
}

#[test]
fn review_request_is_news_when_the_user_had_nothing_to_review() {
    let with = |review| {
        changed(1, |mr| {
            (mr.roles, mr.own_review) = (Roles::REVIEWER, review)
        })
    };
    use ReviewState::{Approved, Started, Unapproved, Unreviewed};
    let scene = Scene::with([]);
    let is_news = |answer: MergeRequestInfo| {
        let refresh = scene.poll(open([answer]));
        refresh.changes.iter().any(|c| c.news.review_requested)
    };
    assert!(is_news(with(Some(Unreviewed))));
    assert!(!is_news(with(Some(Started))));
    assert!(!is_news(with(Some(Unreviewed))));
    assert!(!is_news(with(Some(Approved))));
    assert!(is_news(with(Some(Unreviewed))));
    assert!(!is_news(with(Some(Unapproved))));
}

#[test]
fn merged_and_closed_ones_are_looked_up_once_and_kept() {
    let scene = Scene::with([merge_request(1), merge_request(2), merge_request(3)]);
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    scene.api.has(2, Ok(outcome(MergeRequestState::Closed)));

    let refresh = scene.poll(open([merge_request(3)]));

    let ends: Vec<_> = refresh
        .changes
        .iter()
        .map(|change| {
            (
                change.merge_request.state.clone(),
                change.before,
                change.after,
            )
        })
        .collect();
    assert_eq!(
        ends,
        [
            (MergeRequestState::Merged, Some(Ready), None),
            (MergeRequestState::Closed, Some(Ready), None),
        ]
    );
    assert_eq!(scene.statuses(), [(1, None), (2, None), (3, Some(Ready))]);
    let entries = scene.entries();
    assert_eq!(entries[0].merge_request.info.merged_at, Some(2_000));
    assert_eq!(entries[1].merge_request.closed_at, Some(2_000));

    scene.api.take_looked_up();
    assert_eq!(scene.poll(open([merge_request(3)])).changes, []);
    assert_eq!(scene.api.take_looked_up(), NOTHING_ASKED);
}

#[test]
fn reopened_one_is_listed_again() {
    let scene = Scene::with([merge_request(1)]);
    scene.api.has(1, Ok(outcome(MergeRequestState::Closed)));
    scene.poll(open([]));

    let change = only_change(scene.poll(open([merge_request(1)])));

    assert_eq!((change.before, change.after), (None, Some(Ready)));
    assert_eq!(change.news, News::default(), "it was approved before");
    assert_eq!(scene.entries()[0].merge_request.closed_at, None);
}

#[test]
fn one_that_is_open_elsewhere_or_gone_leaves_until_it_is_found_again() {
    for end in [Ok(outcome(MergeRequestState::Open)), Err(not_found())] {
        let scene = Scene::with([to_review(1)]);
        scene.api.has(1, end);
        let left = only_change(scene.poll(open([])));
        assert_eq!((left.before, left.after), (Some(NeedsYou), None));
        assert_eq!(left.merge_request.state, MergeRequestState::Open);
        assert_eq!(scene.statuses(), []);

        scene.api.take_looked_up();
        assert_eq!(scene.poll(open([])).changes, []);
        assert_eq!(scene.api.take_looked_up(), NOTHING_ASKED);

        let back = only_change(scene.poll(open([to_review(1)])));
        assert_eq!((back.before, back.after), (None, Some(NeedsYou)));
        assert_eq!(back.news, News::default(), "the same request as before");
        assert_eq!(scene.statuses(), [(1, Some(NeedsYou))]);
    }
}

#[test]
fn one_that_is_being_merged_is_kept_and_asked_for_again() {
    let scene = Scene::with([merge_request(1)]);
    scene.api.has(1, Ok(outcome(MergeRequestState::Merging)));
    let merging = only_change(scene.poll(open([])));
    assert_eq!(
        (merging.before, merging.after),
        (Some(Ready), Some(Waiting))
    );
    assert_eq!(scene.poll(open([])).changes, []);
    assert_eq!(scene.api.take_looked_up(), [1, 1]);

    // It failed after the lists were read, so the next answer has it.
    scene.api.has(1, Ok(outcome(MergeRequestState::Open)));
    let failed = only_change(scene.poll(open([])));
    assert_eq!((failed.before, failed.after), (Some(Waiting), Some(Ready)));

    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    assert_eq!(only_change(scene.poll(open([]))).after, None);
}

#[test]
fn incomplete_answer_ends_only_what_is_certain_to_have_ended() {
    let all = (1..=5).map(merge_request);
    let scene = Scene::with(all);
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    scene.api.has(2, Ok(outcome(MergeRequestState::Closed)));
    scene.api.has(3, Ok(outcome(MergeRequestState::Open)));
    scene.api.has(4, Err(not_found()));

    let draft = changed(5, |mr| mr.draft = Some(true));
    let refresh = scene.poll(incomplete([draft.clone()]));

    assert_eq!(refresh.incomplete.as_deref(), Some("single sign-on"));
    assert_eq!(scene.host().incomplete, refresh.incomplete);
    let expected = [
        (1, None),
        (2, None),
        (3, Some(Ready)),
        (4, Some(Ready)),
        (5, Some(Draft)),
    ];
    assert_eq!(scene.statuses(), expected);

    // An answer can stay incomplete for good, so these are not looked up at each poll.
    scene.api.take_looked_up();
    scene.poll(incomplete([draft.clone()]));
    assert_eq!(scene.api.take_looked_up(), NOTHING_ASKED);
    scene.sql("UPDATE merge_requests SET asked_at = asked_at - 601 WHERE number = 3");
    scene.poll(incomplete([draft.clone()]));
    assert_eq!(scene.api.take_looked_up(), [3]);
    // A complete one settles them at once.
    scene.poll(open([draft]));
    assert_eq!(scene.statuses(), [(1, None), (2, None), (5, Some(Draft))]);
}

#[test]
fn failure_changes_nothing_and_is_remembered_until_the_next_success() {
    let scene = Scene::with([merge_request(1)]);
    let before = scene.entries();
    let success = scene.host().last_success_at;
    assert!(success.is_some());

    scene.api.answers(Err(unreachable()));
    let error = scene
        .state
        .refresh_merge_requests(&host(), &|| true)
        .expect_err("no answer");

    assert!(
        matches!(
            &error,
            WorkpotError::Remote(RemoteError::Unreachable { .. })
        ),
        "{error:?}"
    );
    assert_eq!(scene.entries(), before);
    let record = scene.host();
    assert_eq!(record.last_success_at, success);
    assert!(record.last_error.expect("error").contains("no such host"));
    assert!(record.last_error_at.is_some());
    assert_eq!(record.last_error_kind, Some(RemoteErrorKind::Unreachable));

    scene
        .state
        .plan_merge_request_attempt(&host(), 77)
        .expect("plan");
    assert_eq!(scene.host().next_attempt_at, Some(77));
    scene.poll(open([merge_request(1)]));
    let record = scene.host();
    assert_eq!((record.last_error, record.last_error_at), (None, None));
    assert_eq!(record.last_error_kind, None);
    assert_eq!(record.next_attempt_at, None);
    assert_eq!(record.user.as_deref(), Some("me"));
}

#[test]
fn first_success_is_the_baseline_also_after_a_failure() {
    let scene = Scene::empty();
    scene.api.answers(Err(unreachable()));
    let failed = scene.state.refresh_merge_requests(&host(), &|| true);
    failed.expect_err("no answer");
    assert_eq!(scene.host().last_success_at, None);
    assert!(scene.poll(open([merge_request(1)])).is_baseline);
    assert!(!scene.poll(open([merge_request(1)])).is_baseline);
}

#[test]
fn only_some_are_looked_up_at_once_and_the_others_come_next() {
    let count = MAX_LOOKUPS as u64 + 3;
    let scene = Scene::with((1..=count).map(merge_request));
    for number in 1..=count {
        let failed = RemoteError::Failed("odd answer".into());
        scene.api.has(number, Err(failed));
    }

    assert_eq!(scene.poll(open([])).changes, []);
    let first = scene.api.take_looked_up();
    assert_eq!(first.len(), MAX_LOOKUPS);
    assert!(scene.statuses().iter().all(|(_, s)| *s == Some(Ready)));

    for number in 1..=count {
        scene
            .api
            .has(number, Ok(outcome(MergeRequestState::Merged)));
    }
    scene.poll(open([]));
    let second = scene.api.take_looked_up();
    assert_eq!(second[..3], [count - 2, count - 1, count]);
    scene.poll(open([]));
    assert_eq!(scene.api.take_looked_up().len(), 3);
    assert!(scene.statuses().iter().all(|(_, s)| s.is_none()));
}

#[test]
fn host_that_stops_answering_is_not_asked_for_the_rest() {
    let scene = Scene::with((1..=3).map(merge_request));
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    scene.api.has(2, Err(unreachable()));

    let refresh = scene.poll(open([]));

    assert_eq!(only_change(refresh).merge_request.number, 1);
    assert_eq!(scene.api.take_looked_up(), [1, 2]);
    let expected = [(1, None), (2, Some(Ready)), (3, Some(Ready))];
    assert_eq!(scene.statuses(), expected);
}

/// The same as a crash after the answer was stored.
#[test]
fn stop_between_the_steps_leaves_nothing_wrong() {
    let scene = Scene::with([merge_request(1), merge_request(2)]);
    scene
        .api
        .answers(Ok(open([changed(2, |mr| mr.draft = Some(true))])));
    let asked = Arc::new(AtomicU32::new(0));
    let counter = asked.clone();
    scene.api.while_asked(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });

    let wanted = || asked.load(Ordering::SeqCst) == 0;
    let refresh = scene.state.refresh_merge_requests(&host(), &wanted);

    // What is stored is told.
    let change = only_change(refresh.expect("the answer was stored"));
    assert_eq!(change.merge_request.number, 2);
    assert_eq!(scene.statuses(), [(1, Some(Ready)), (2, Some(Draft))]);

    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    scene.poll(open([merge_request(2)]));
    assert_eq!(scene.statuses(), [(1, None), (2, Some(Ready))]);
}

#[test]
fn cancelled_request_is_no_failure_of_the_host() {
    let scene = Scene::with([merge_request(1)]);
    scene.api.answers(Err(unreachable()));
    let stopped = scene.state.refresh_merge_requests(&host(), &|| false);
    assert!(
        matches!(stopped, Err(WorkpotError::Cancelled)),
        "{stopped:?}"
    );
    assert_eq!(scene.host().last_error, None);
}

#[test]
fn one_that_was_found_again_meanwhile_is_not_ended() {
    let scene = Scene::with([merge_request(1)]);
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    let database = scene.state.database_path().to_path_buf();
    // Another refresh stores the MR during the lookup.
    scene.api.while_asked(move || {
        let conn = rusqlite::Connection::open(&database).expect("open");
        conn.execute("UPDATE merge_requests SET fetched_at = fetched_at + 1", [])
            .expect("found again");
    });
    assert_eq!(scene.poll(open([])).changes, []);
    assert_eq!(scene.statuses(), [(1, Some(Ready))]);
}

/// Locks are not reentrant, so another thread has to get them while a request runs.
#[test]
fn no_lock_is_held_while_the_host_is_asked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let api = Arc::new(FakeHost::default());
    let state = Arc::new(open_state(dir.path(), api.clone()));
    api.answers(Ok(open([merge_request(1)])));
    state
        .refresh_merge_requests(&host(), &|| true)
        .expect("refresh");

    let during = state.clone();
    api.while_asked(move || {
        let state = during.clone();
        let (done, is_done) = mpsc::channel();
        std::thread::spawn(move || {
            let write = |conn: &rusqlite::Connection| {
                Ok(conn.execute("UPDATE mr_hosts SET incomplete = NULL", [])?)
            };
            state.db().with_write(write).expect("write");
            state.list_repos().expect("read");
            drop(state.config_mut().expect("config"));
            done.send(()).expect("send");
        });
        is_done
            .recv_timeout(Duration::from_secs(10))
            .expect("a lock is held during a request");
    });
    api.has(1, Ok(outcome(MergeRequestState::Merged)));
    api.answers(Ok(open([])));
    state
        .refresh_merge_requests(&host(), &|| true)
        .expect("refresh");
    assert_eq!(api.take_looked_up(), [1]);
}

#[test]
fn merge_requests_of_another_login_are_not_those_of_the_user() {
    let scene = Scene::with([merge_request(1), to_review(2), merge_request(3)]);
    scene.api.has(3, Ok(outcome(MergeRequestState::Merged)));
    scene.poll(open([merge_request(1), to_review(2)]));
    scene.api.take_looked_up();

    let as_ann = |answer: OpenMergeRequests| OpenMergeRequests {
        user: "ann".into(),
        ..answer
    };
    let shared = changed(2, |mr| {
        mr.roles = Roles::REVIEWER;
        mr.own_review = None;
    });
    // Also when the answer has gaps: what it does not have was found for somebody else.
    let refresh = scene.poll(as_ann(incomplete([shared])));

    assert!(refresh.is_baseline);
    assert_eq!(scene.api.take_looked_up(), NOTHING_ASKED);
    assert_eq!(scene.statuses(), [(2, Some(Waiting)), (3, None)]);
    let entries = scene.entries();
    assert_eq!(entries[0].merge_request.info.own_review, None);
    let merged = &entries[1].merge_request.info;
    assert_eq!(merged.roles, Roles::default());
    assert_eq!(merged.state, MergeRequestState::Merged);

    let again = scene.poll(as_ann(open([to_review(1), to_review(2)])));
    assert!(!again.is_baseline);
    let news: Vec<bool> = again
        .changes
        .iter()
        .map(|change| change.news.review_requested)
        .collect();
    assert_eq!(news, [false, false], "can have been there all the time");
    // The case of a login has no meaning.
    let same = OpenMergeRequests {
        user: "Ann".into(),
        ..open([to_review(1), to_review(2)])
    };
    assert!(!scene.poll(same).is_baseline);
}

#[test]
fn other_hosts_are_left_alone() {
    let scene = Scene::with([merge_request(1)]);
    let mut other = host();
    other.host = "Other.Example.com".into();
    let mut on_other = merge_request(1);
    on_other.host = other.clone();
    scene.api.answers(Ok(open([on_other.clone()])));
    let refresh = scene.state.refresh_merge_requests(&other, &|| true);
    assert!(refresh.expect("refresh").is_baseline);
    assert_eq!(scene.statuses().len(), 2);

    // The same host, however it is written.
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    other.host = "OTHER.example.com".into();
    scene.api.answers(Ok(open([])));
    let refresh = scene.state.refresh_merge_requests(&other, &|| true);
    assert_eq!(refresh.expect("refresh").changes.len(), 1);
    assert_eq!(scene.statuses(), [(1, Some(Ready)), (1, None)]);
    let hosts = scene.state.merge_request_hosts().expect("hosts");
    assert_eq!(hosts.len(), 2);
}

type Edit = fn(&mut MergeRequestInfo);

const NOTHING: Edit = |_| {};
const CHECKING: Edit = |mr| {
    mr.merge_status = Some(MergeStatus::Checking);
    mr.conflicts = None;
};
const CONFLICTING: Edit = |mr| {
    mr.merge_status = Some(MergeStatus::Conflicts);
    mr.conflicts = Some(true);
};

#[test]
fn host_that_still_checks_does_not_change_the_status() {
    let discussions: Edit = |mr| {
        mr.merge_status = Some(MergeStatus::OpenDiscussions);
        mr.open_discussions = Some(true);
    };
    for (known, expected) in [
        (NOTHING, Ready),
        (CONFLICTING, Failing),
        (discussions, NeedsYou),
    ] {
        let scene = Scene::with([changed(1, known)]);
        for _ in 0..3 {
            assert_eq!(scene.poll(open([changed(1, CHECKING)])).changes, []);
        }
        assert_eq!(scene.stored(), changed(1, known));
        assert_eq!(scene.statuses(), [(1, Some(expected))]);
    }
}

#[test]
fn new_head_commit_forgets_what_was_checked_for_the_old_one() {
    let pushed: Edit = |mr| {
        CHECKING(mr);
        mr.head_commit = Some("2".repeat(40));
    };
    let unknown_commit: Edit = |mr| {
        CHECKING(mr);
        mr.head_commit = None;
    };
    for next in [pushed, unknown_commit] {
        for known in [NOTHING, CONFLICTING] {
            let scene = Scene::with([changed(1, known)]);
            scene.poll(open([changed(1, next)]));
            assert_eq!(scene.stored(), changed(1, next));
            assert_eq!(scene.statuses(), [(1, Some(Waiting))]);
        }
    }
}

#[test]
fn newer_facts_win_over_the_merge_status_from_before() {
    let cases: [(&str, Edit, Edit, MrStatus); 6] = [
        (
            "approval withdrawn",
            |_| {},
            |mr| mr.approval.approved = Some(false),
            Waiting,
        ),
        (
            "pipeline failed",
            |_| {},
            |mr| mr.pipeline = Some(PipelineState::Failed),
            Failing,
        ),
        ("conflicts", |_| {}, |mr| mr.conflicts = Some(true), Failing),
        (
            "conflicts solved",
            CONFLICTING,
            |mr| mr.conflicts = Some(false),
            Waiting,
        ),
        (
            "no draft any more",
            |mr| (mr.draft, mr.merge_status) = (Some(true), Some(MergeStatus::Draft)),
            |_| {},
            Waiting,
        ),
        (
            "changes accepted",
            |mr| {
                mr.changes_requested = Some(true);
                mr.merge_status = Some(MergeStatus::ChangesRequested);
            },
            |_| {},
            Waiting,
        ),
    ];
    for (name, known, news, expected) in cases {
        let scene = Scene::with([changed(1, known)]);
        let next = changed(1, |mr| {
            CHECKING(mr);
            news(mr);
        });
        scene.poll(open([next]));
        assert_eq!(scene.statuses(), [(1, Some(expected))], "{name}");
    }
}

#[test]
fn verdict_without_a_word_about_conflicts_ends_them() {
    let scene = Scene::with([changed(1, CONFLICTING)]);
    scene.poll(open([changed(1, |mr| mr.conflicts = None)]));
    assert_eq!(scene.statuses(), [(1, Some(Ready))]);
}

/// Without a commit nobody can tell whether the facts are about the same one.
#[test]
fn nothing_is_kept_when_neither_answer_has_a_head_commit() {
    let without_commit = changed(1, |mr| mr.head_commit = None);
    let mut next = without_commit.clone();
    CHECKING(&mut next);
    let scene = Scene::with([without_commit]);
    scene.poll(open([next]));
    assert_eq!(scene.statuses(), [(1, Some(Waiting))]);
}

#[test]
fn reason_that_is_known_to_be_gone_is_not_kept() {
    let drafted: Edit = |mr| (mr.draft, mr.merge_status) = (Some(true), Some(MergeStatus::Draft));
    let solved: Edit = |mr| mr.conflicts = Some(false);
    for (known, news) in [(drafted, NOTHING), (CONFLICTING, solved)] {
        let scene = Scene::with([changed(1, known)]);
        let next = changed(1, |mr| {
            CHECKING(mr);
            news(mr);
        });
        scene.poll(open([next]));
        assert_eq!(scene.stored().merge_status, Some(MergeStatus::Checking));
    }
}

#[test]
fn review_ends_with_the_role() {
    let scene = Scene::with([to_review(1)]);
    scene.poll(open([merge_request(1)]));
    assert_eq!(scene.stored(), merge_request(1));
}

#[test]
fn impossible_number_does_not_spoil_the_answer() {
    let scene = Scene::with([]);
    scene.poll(open([merge_request(u64::MAX), merge_request(1)]));
    assert_eq!(scene.statuses(), [(1, Some(Ready))]);
}

/// An error of the host beside the data leaves gaps.
#[test]
fn facts_that_were_not_read_stay_for_the_same_commit() {
    let known = changed(1, |mr| {
        mr.roles = Roles::REVIEWER;
        mr.own_review = Some(ReviewState::Approved);
    });
    let gaps: Edit = |mr| {
        mr.draft = None;
        mr.author = None;
        mr.approval = Approval::default();
        mr.changes_requested = None;
        mr.own_review = None;
        mr.pipeline = None;
        mr.merge_status = None;
        mr.conflicts = None;
    };
    let scene = Scene::with([known.clone()]);
    let mut next = known.clone();
    gaps(&mut next);
    assert_eq!(scene.poll(incomplete([next.clone()])).changes, []);
    assert_eq!(scene.stored(), known);

    next.head_commit = Some("2".repeat(40));
    scene.poll(incomplete([next.clone()]));
    next.author = known.author;
    next.own_review = known.own_review;
    assert_eq!(scene.stored(), next);
}

#[test]
fn complete_answer_has_the_last_word_on_unknown_facts() {
    let unknown: [Edit; 3] = [
        |mr| mr.approval = Approval::default(),
        |mr| mr.merge_status = None,
        |mr| (mr.approval, mr.pipeline) = (Approval::default(), None),
    ];
    for edit in unknown {
        let scene = Scene::with([merge_request(1)]);
        scene.poll(open([changed(1, edit)]));
        assert_eq!(scene.stored(), changed(1, edit));
        assert_eq!(scene.statuses(), [(1, Some(Waiting))]);
    }
}

#[test]
fn new_discussion_wins_over_the_merge_status_from_before() {
    let with = |open_discussions, edit: Edit| {
        changed(1, |mr| {
            mr.open_discussions = Some(open_discussions);
            edit(mr);
        })
    };
    for (before, expected) in [(false, Waiting), (true, Ready)] {
        let scene = Scene::with([with(before, NOTHING)]);
        scene.poll(open([with(true, CHECKING)]));
        assert_eq!(scene.statuses(), [(1, Some(expected))]);
    }
}

#[test]
fn own_one_that_was_dropped_is_still_found_to_be_merged() {
    let behind = Scene::with([merge_request(1)]);
    behind.api.has(1, Ok(outcome(MergeRequestState::Open)));
    behind.poll(open([]));

    let other_login = Scene::with([merge_request(1)]);
    other_login.poll(OpenMergeRequests {
        user: "other".into(),
        ..open([])
    });
    // It is not theirs.
    other_login.poll(OpenMergeRequests {
        user: "other".into(),
        ..open([])
    });
    assert_eq!(other_login.api.take_looked_up(), NOTHING_ASKED);

    for scene in [behind, other_login] {
        assert_eq!(scene.statuses(), []);
        scene.api.has(1, Ok(outcome(MergeRequestState::Open)));
        scene.sql("UPDATE merge_requests SET asked_at = asked_at - 601, ended_at = 7000000000");
        assert_eq!(scene.poll(open([])).changes, []);
        // Not each time, and it does not live longer because of it.
        scene.api.take_looked_up();
        scene.poll(open([]));
        assert_eq!(scene.api.take_looked_up(), NOTHING_ASKED);
        assert_eq!(
            scene.sql("UPDATE merge_requests SET asked_at = 0 WHERE ended_at = 7000000000"),
            1
        );

        scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
        let merged = only_change(scene.poll(open([]))).merge_request;
        assert_eq!(
            (merged.merged_at, merged.roles),
            (Some(2_000), Roles::AUTHOR)
        );
        assert_eq!(scene.statuses(), [(1, None)]);
        assert_eq!(scene.poll(open([])).changes, []);
    }
}

#[test]
fn what_was_hidden_by_gaps_is_no_news() {
    let scene = Scene::empty();
    assert!(scene.poll(incomplete([to_review(1)])).is_baseline);
    let shown = scene.poll(open([to_review(1), to_review(2)]));
    assert_eq!(only_change(shown).news, News::default());
    let requested = scene.poll(open([to_review(1), to_review(2), to_review(3)]));
    assert!(only_change(requested).news.review_requested);

    // An answer with gaps in between hides nothing that was known.
    scene.poll(incomplete([to_review(1), to_review(2), to_review(3)]));
    let requested = scene.poll(open((1..=4).map(to_review)));
    assert!(only_change(requested).news.review_requested);
}

#[test]
fn assigned_one_that_was_dropped_is_still_found_to_be_merged() {
    let assigned = changed(1, |mr| {
        mr.roles = Roles::ASSIGNEE;
        mr.author.as_mut().expect("author").username = "jane".into();
    });
    let scene = Scene::with([assigned]);
    scene.api.has(1, Ok(outcome(MergeRequestState::Open)));
    scene.poll(open([]));
    scene.sql("UPDATE merge_requests SET asked_at = 0");
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    let merged = only_change(scene.poll(open([]))).merge_request;
    assert_eq!(merged.roles, Roles::ASSIGNEE);
    assert_eq!(scene.statuses(), [(1, None)]);
}

#[test]
fn review_that_was_not_read_is_no_news_after_a_push() {
    let scene = Scene::with([to_review(1)]);
    let pushed = |own_review| {
        let mut info = to_review(1);
        info.head_commit = Some("2".repeat(40));
        info.own_review = own_review;
        info
    };
    scene.poll(incomplete([pushed(None)]));
    assert_eq!(
        scene
            .poll(open([pushed(Some(ReviewState::Unreviewed))]))
            .changes,
        []
    );
}

/// Lacks what the host could not read.
fn unread(number: u64) -> MergeRequestInfo {
    changed(number, |mr| {
        mr.head_commit = None;
        mr.approval = Approval::default();
        mr.pipeline = None;
    })
}

fn approved_and_failed(head: &str) -> MergeRequestInfo {
    changed(1, |mr| {
        mr.head_commit = Some(head.repeat(40));
        mr.pipeline = Some(PipelineState::Failed);
    })
}

#[test]
fn facts_that_an_answer_lacks_are_not_news_again_with_the_next_one() {
    let pushed_unread = MergeRequestInfo {
        head_commit: Some("2".repeat(40)),
        ..unread(1)
    };
    let head_unread = MergeRequestInfo {
        head_commit: None,
        ..approved_and_failed("1")
    };
    let fresh_failure = News {
        pipeline_failed: true,
        ..News::default()
    };
    for (gap, next_head, expected) in [
        (unread(1), "1", News::default()),
        (pushed_unread, "2", fresh_failure),
        (head_unread.clone(), "1", News::default()),
        (head_unread, "2", fresh_failure),
    ] {
        for gap_answer in [incomplete([gap.clone()]), open([gap])] {
            let scene = Scene::with([approved_and_failed("1")]);
            for change in scene.poll(gap_answer).changes {
                assert_eq!(change.news, News::default());
            }
            let next = only_change(scene.poll(open([approved_and_failed(next_head)])));
            assert_eq!(next.news, expected, "{next:?}");
        }
    }
}

#[test]
fn failure_of_a_commit_that_is_named_later_is_told_once() {
    let scene = Scene::with([merge_request(1)]);
    let unnamed = MergeRequestInfo {
        head_commit: None,
        ..approved_and_failed("1")
    };
    let told = only_change(scene.poll(incomplete([unnamed])));
    assert!(told.news.pipeline_failed);
    let named = only_change(scene.poll(open([approved_and_failed("1")])));
    assert!(!named.news.pipeline_failed);
}

#[test]
fn review_request_is_no_news_again_after_an_answer_without_the_reviews() {
    let both = |own_review: Option<ReviewState>| {
        changed(1, |mr| {
            mr.roles = Roles::ASSIGNEE;
            mr.roles.reviewer = own_review.is_some();
            mr.own_review = own_review;
        })
    };
    let requested = || open([both(Some(ReviewState::Unreviewed))]);
    let scene = Scene::with([both(None)]);
    assert!(only_change(scene.poll(requested())).news.review_requested);

    scene.poll(incomplete([both(None)]));
    assert!(!only_change(scene.poll(requested())).news.review_requested);

    // The request was withdrawn for certain, and is another one now.
    scene.poll(open([both(None)]));
    assert!(only_change(scene.poll(requested())).news.review_requested);
}

#[test]
fn what_the_former_login_had_to_review_is_news_for_the_next_one() {
    let as_ann = |merge_requests: Vec<MergeRequestInfo>| OpenMergeRequests {
        user: "ann".into(),
        ..open(merge_requests)
    };
    let scene = Scene::with([to_review(1)]);
    assert!(scene.poll(as_ann(vec![])).is_baseline);
    let requested = only_change(scene.poll(as_ann(vec![to_review(1)])));
    assert!(requested.news.review_requested);
}

#[test]
fn what_the_first_answer_could_not_read_is_no_news() {
    let scene = Scene::empty();
    assert!(scene.poll(incomplete([unread(1)])).is_baseline);
    let read = only_change(scene.poll(open([approved_and_failed("1")])));
    assert_eq!(read.news, News::default());
    let next = only_change(scene.poll(open([approved_and_failed("2")])));
    assert!(next.news.pipeline_failed);
}

#[test]
fn review_request_that_the_first_complete_answer_shows_is_no_news() {
    let scene = Scene::empty();
    let assigned = MergeRequestInfo {
        roles: Roles::ASSIGNEE,
        ..unread(1)
    };
    scene.poll(incomplete([assigned.clone()]));
    let mut requested = assigned;
    requested.roles.reviewer = true;
    requested.own_review = Some(ReviewState::Unreviewed);

    let change = only_change(scene.poll(open([requested])));

    assert_eq!(change.news, News::default());
}

/// Some hosts never give a complete answer.
#[test]
fn what_was_known_is_news_when_it_changes_also_without_a_complete_answer() {
    let own = |approved: bool, pipeline| {
        changed(1, |mr| {
            mr.roles = Roles::ASSIGNEE;
            mr.approval.approved = Some(approved);
            mr.pipeline = Some(pipeline);
        })
    };
    let scene = Scene::empty();
    scene.poll(incomplete([own(false, PipelineState::Success)]));
    let gap = MergeRequestInfo {
        roles: Roles::ASSIGNEE,
        ..unread(1)
    };
    scene.poll(incomplete([gap]));
    let mut requested = own(true, PipelineState::Failed);
    requested.roles.reviewer = true;
    requested.own_review = Some(ReviewState::Unreviewed);

    let change = only_change(scene.poll(incomplete([requested])));

    let all = News {
        approved: true,
        pipeline_failed: true,
        review_requested: true,
    };
    assert_eq!(change.news, all);
}

#[test]
fn one_that_cannot_be_looked_up_does_not_hold_up_the_others() {
    let scene = Scene::with([merge_request(1), merge_request(2)]);
    scene.api.has(1, Err(unreachable()));
    scene.api.has(2, Ok(outcome(MergeRequestState::Merged)));
    assert_eq!(scene.poll(open([])).interruption, Some(unreachable()));

    scene.poll(open([]));

    assert_eq!(scene.api.take_looked_up(), [1, 2, 1]);
    assert_eq!(scene.statuses(), [(1, Some(Ready)), (2, None)]);
}

#[test]
fn approvals_are_not_mixed_from_two_answers() {
    let not_needed = Approval {
        approved: Some(true),
        required: Some(0),
        left: Some(0),
        approved_by: Some(Vec::new()),
    };
    let now_needed = Approval {
        approved: Some(false),
        ..Approval::default()
    };
    let with = |approval: &Approval| changed(1, |mr| mr.approval = approval.clone());
    let scene = Scene::with([with(&not_needed)]);
    scene.poll(open([with(&now_needed)]));
    assert_eq!(scene.stored().approval, now_needed);
    assert_eq!(scene.statuses(), [(1, Some(Waiting))]);

    let hidden = Approval {
        approved: Some(true),
        ..Approval::default()
    };
    let scene = Scene::with([merge_request(1)]);
    scene.poll(incomplete([with(&hidden)]));
    let approved_by = scene.stored().approval.approved_by;
    assert_eq!(approved_by, Some(vec!["jane".into()]));
}

#[test]
fn what_has_ended_is_deleted_after_a_while() {
    let scene = Scene::with((1..=4).map(merge_request));
    scene.api.has(1, Ok(outcome(MergeRequestState::Merged)));
    scene.api.has(2, Ok(outcome(MergeRequestState::Closed)));
    scene.api.has(3, Err(not_found()));
    scene.poll(open([merge_request(4)]));
    let rows = || scene.sql("UPDATE merge_requests SET number = number");
    let after_days = |days: u32| {
        scene.sql(&format!(
            "UPDATE merge_requests SET ended_at = ended_at - 86400 * {days}"
        ));
        scene.poll(open([merge_request(4)]));
        rows()
    };

    assert_eq!(after_days(29), 4);
    assert_eq!(
        after_days(2),
        3,
        "the one that no longer concerned the user"
    );
    assert_eq!(after_days(148), 3);
    assert_eq!(after_days(2), 1);
    assert_eq!(scene.statuses(), [(4, Some(Ready))], "an open one stays");
}

#[test]
fn reset_forgets_everything_and_starts_with_a_new_baseline() {
    let mut scene = Scene::with([merge_request(1)]);
    scene.state.reset_database().expect("reset");
    assert_eq!(scene.statuses(), []);
    assert_eq!(scene.state.merge_request_hosts().expect("hosts"), []);
    assert!(scene.poll(open([merge_request(1)])).is_baseline);
}
