//! Merge requests of GitLab through a fake `glab`. All data is invented.

#![allow(clippy::disallowed_methods)]

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Mutex;
use workpot_core::domain::config::{RemoteHost, RemoteProvider};
use workpot_core::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestOutcome, MergeRequestState, MergeStatus,
    OpenMergeRequests, PipelineState, ProjectRef, ReviewState, Roles,
};
use workpot_core::infra::remote_provider::{
    CommandOutput, CommandRunner, GhGlabProvider, RemoteApi, RemoteError, Wanted,
};

const AUTHORED: &str = "authoredMergeRequests";
const ASSIGNED: &str = "assignedMergeRequests";
const REVIEW: &str = "reviewRequestedMergeRequests";

/// 2026-01-02T03:04:05Z.
const UPDATED_AT: i64 = 1_767_323_045;

/// Gives the prepared answers in order, and keeps the arguments of each call.
struct Glab {
    answers: Mutex<VecDeque<std::io::Result<CommandOutput>>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Glab {
    fn new(answers: impl IntoIterator<Item = std::io::Result<CommandOutput>>) -> Self {
        Self {
            answers: Mutex::new(answers.into_iter().collect()),
            calls: Mutex::default(),
        }
    }

    fn read(&self) -> Result<OpenMergeRequests, RemoteError> {
        GhGlabProvider::with_runner(self).open_merge_requests(&host(), &|| true)
    }

    fn outcome(&self) -> Result<MergeRequestOutcome, RemoteError> {
        GhGlabProvider::with_runner(self).merge_request_outcome(
            &host(),
            "acme/platform",
            42,
            &|| true,
        )
    }

    fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
    }

    /// Variables of a call, all but the query.
    fn variables(&self, call: usize) -> Vec<String> {
        let args = &self.calls()[call];
        let is_flag = |arg: &&String| *arg == "-f" || *arg == "-F";
        args.iter()
            .filter(|arg| !is_flag(arg))
            .skip(4)
            .filter(|arg| !arg.starts_with("query="))
            .cloned()
            .collect()
    }
}

impl CommandRunner for &Glab {
    fn run(&self, program: &str, args: &[String], _: Wanted<'_>) -> std::io::Result<CommandOutput> {
        assert_eq!(program, "glab");
        self.calls.lock().expect("calls").push(args.to_vec());
        let answer = self.answers.lock().expect("answers").pop_front();
        answer.expect("one call too many")
    }
}

fn host() -> RemoteHost {
    RemoteHost {
        provider: RemoteProvider::Gitlab,
        host: "git.example.com".into(),
    }
}

fn answer(body: Value) -> std::io::Result<CommandOutput> {
    Ok(CommandOutput {
        success: true,
        stdout: body.to_string(),
        stderr: String::new(),
    })
}

fn failure(stdout: &str, stderr: &str) -> std::io::Result<CommandOutput> {
    Ok(CommandOutput {
        success: false,
        stdout: stdout.into(),
        stderr: stderr.into(),
    })
}

/// A merge request that Jane wrote and that waits for the review of the user, `me`.
fn node(number: u64) -> Value {
    json!({
        "iid": number.to_string(),
        "title": "ABC-123 Add a cache",
        "webUrl": format!("https://git.example.com/acme/platform/-/merge_requests/{number}"),
        "state": "opened",
        "draft": false,
        "sourceBranch": "ABC-123-cache",
        "diffHeadSha": "1111111111111111111111111111111111111111",
        "updatedAt": "2026-01-02T03:04:05Z",
        "mergedAt": null,
        "approved": false,
        "approvalsRequired": 2,
        "approvalsLeft": 1,
        "approvedBy": { "nodes": [{ "username": "joe" }] },
        "detailedMergeStatus": "NOT_APPROVED",
        "conflicts": false,
        "headPipeline": { "status": "SUCCESS" },
        "sourceProject": {
            "fullPath": "acme/platform",
            "webUrl": "https://git.example.com/acme/platform",
        },
        "targetProject": {
            "fullPath": "acme/platform",
            "webUrl": "https://git.example.com/acme/platform",
        },
        "author": { "username": "jane", "bot": false },
        "reviewers": { "nodes": [
            { "username": "joe", "mergeRequestInteraction": { "reviewState": "APPROVED" } },
            { "username": "me", "mergeRequestInteraction": { "reviewState": "UNREVIEWED" } },
        ] },
    })
}

fn node_with(changes: Value) -> Value {
    let mut node = node(42);
    let fields = node.as_object_mut().expect("object");
    for (key, value) in changes.as_object().expect("object") {
        fields.insert(key.clone(), value.clone());
    }
    node
}

fn page(nodes: impl IntoIterator<Item = Value>) -> Value {
    page_before(None, nodes)
}

fn page_before(next: Option<&str>, nodes: impl IntoIterator<Item = Value>) -> Value {
    json!({
        "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
        "nodes": nodes.into_iter().collect::<Vec<Value>>(),
    })
}

/// The lists that are not given are empty.
fn data(lists: &[(&str, Value)]) -> Value {
    let mut user = json!({ "username": "me" });
    for name in [AUTHORED, ASSIGNED, REVIEW] {
        user[name] = page([]);
    }
    for (name, page) in lists {
        user[*name] = page.clone();
    }
    json!({ "data": { "currentUser": user } })
}

/// The one merge request of a complete answer with only `node`.
fn read_one(node: Value) -> MergeRequestInfo {
    let found = Glab::new([answer(data(&[(REVIEW, page([node]))]))])
        .read()
        .expect("read");
    assert_eq!(found.incomplete, None);
    let [merge_request] = found.merge_requests.try_into().expect("one");
    merge_request
}

#[test]
fn merge_request_to_review_has_all_facts() {
    let project = ProjectRef {
        path: "acme/platform".into(),
        web_url: Some("https://git.example.com/acme/platform".into()),
    };
    assert_eq!(
        read_one(node(42)),
        MergeRequestInfo {
            host: host(),
            target_project: project.clone(),
            number: 42,
            title: "ABC-123 Add a cache".into(),
            web_url: "https://git.example.com/acme/platform/-/merge_requests/42".into(),
            state: MergeRequestState::Open,
            draft: Some(false),
            source_branch: "ABC-123-cache".into(),
            source_project: Some(project),
            head_commit: Some("1".repeat(40)),
            author: Some(Author {
                username: "jane".into(),
                bot: Some(false),
            }),
            roles: Roles {
                reviewer: true,
                ..Roles::default()
            },
            approval: Approval {
                approved: Some(false),
                required: Some(2),
                left: Some(1),
                approved_by: Some(vec!["joe".into()]),
            },
            changes_requested: Some(false),
            own_review: Some(ReviewState::Unreviewed),
            pipeline: Some(PipelineState::Success),
            merge_status: Some(MergeStatus::NotApproved),
            conflicts: Some(false),
            updated_at: Some(UPDATED_AT),
            merged_at: None,
        }
    );
}

#[test]
fn one_call_reads_all_lists_and_values_go_in_variables() {
    let glab = Glab::new([answer(data(&[]))]);

    let found = glab.read().expect("read");

    assert_eq!((found.user.as_str(), found.is_complete()), ("me", true));
    let calls = glab.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0][..4],
        ["api", "graphql", "--hostname", "git.example.com"]
    );
    assert_eq!(
        glab.variables(0),
        [
            "first=50",
            "people=20",
            "withAuthored=true",
            "withAssigned=true",
            "withReview=true"
        ]
    );
}

#[test]
fn merge_request_with_several_roles_is_one_entry() {
    let own = |n| {
        let mut node = node(n);
        node["author"]["username"] = json!("me");
        node
    };
    let found = Glab::new([answer(data(&[
        (AUTHORED, page([own(1), own(2)])),
        (ASSIGNED, page([own(2), node(3)])),
        (REVIEW, page([own(2), node(3), node(4)])),
    ]))])
    .read()
    .expect("read");

    let roles: Vec<(u64, bool, bool, bool)> = found
        .merge_requests
        .iter()
        .map(|mr| {
            let Roles {
                author,
                assignee,
                reviewer,
            } = mr.roles;
            (mr.number, author, assignee, reviewer)
        })
        .collect();
    assert_eq!(
        roles,
        [
            (1, true, false, false),
            (2, true, true, true),
            (3, false, true, true),
            (4, false, false, true),
        ]
    );
}

#[test]
fn same_number_in_two_projects_is_two_merge_requests() {
    let other = json!({ "fullPath": "acme/tools", "webUrl": null });
    let found = Glab::new([answer(data(&[(
        AUTHORED,
        page([node(42), node_with(json!({ "targetProject": other }))]),
    )]))])
    .read()
    .expect("read");
    assert_eq!(found.merge_requests.len(), 2);
}

#[test]
fn fork_draft_and_deleted_accounts() {
    let fork = read_one(node_with(json!({
        "draft": true,
        "detailedMergeStatus": "DRAFT_STATUS",
        "sourceProject": { "fullPath": "jane/platform", "webUrl": null },
    })));
    assert_eq!(fork.draft, Some(true));
    assert_eq!(fork.merge_status, Some(MergeStatus::Draft));
    assert_eq!(fork.source_project.expect("fork").path, "jane/platform");
    assert_eq!(fork.target_project.path, "acme/platform");

    let orphan = read_one(node_with(json!({ "sourceProject": null, "author": null })));
    assert_eq!((orphan.source_project, orphan.author), (None, None));
}

#[test]
fn no_pipeline_is_not_an_unknown_one() {
    let pipeline = |value: Value| read_one(node_with(json!({ "headPipeline": value }))).pipeline;
    let status = |status: &str| pipeline(json!({ "status": status }));

    assert_eq!(status("FAILED"), Some(PipelineState::Failed));
    assert_eq!(status("MANUAL"), Some(PipelineState::Manual));
    assert_eq!(pipeline(Value::Null), Some(PipelineState::Absent));
    assert_eq!(pipeline(json!({})), None);
    assert_eq!(
        status("BRAND_NEW"),
        Some(PipelineState::Other("BRAND_NEW".into()))
    );
}

#[test]
fn approved_without_approvers_is_told_apart() {
    let nobody = read_one(node_with(json!({
        "approved": true, "approvalsRequired": 0, "approvalsLeft": 0,
        "approvedBy": { "nodes": [] },
    })));
    assert_eq!(nobody.approval.approved, Some(true));
    assert_eq!(nobody.approval.is_given(), Some(false));

    let one_left = read_one(node_with(json!({ "approved": true, "approvalsLeft": 1 })));
    assert_eq!(one_left.approval.approved, Some(true));
    assert_eq!(one_left.approval.left, Some(1));
    assert_eq!(one_left.approval.is_given(), Some(true));
}

#[test]
fn conflicts_are_unknown_until_gitlab_has_checked() {
    let conflicts = |conflicts: Value, status: Value| {
        let node = node_with(json!({ "conflicts": conflicts, "detailedMergeStatus": status }));
        read_one(node).conflicts
    };
    assert_eq!(conflicts(json!(false), json!("UNCHECKED")), None);
    assert_eq!(conflicts(json!(false), json!("CHECKING")), None);
    assert_eq!(conflicts(json!(false), Value::Null), None);
    assert_eq!(conflicts(json!(false), json!("MERGEABLE")), Some(false));
    assert_eq!(conflicts(json!(true), json!("UNCHECKED")), Some(true));
    assert_eq!(conflicts(Value::Null, json!("CONFLICT")), Some(true));
    assert_eq!(conflicts(Value::Null, json!("MERGEABLE")), None);
}

#[test]
fn changes_requested_by_any_reviewer() {
    let read = |states: &[(&str, Value)], status: &str| {
        let reviewers: Vec<Value> = states
            .iter()
            .map(|(who, state)| {
                json!({ "username": who, "mergeRequestInteraction": { "reviewState": state } })
            })
            .collect();
        read_one(node_with(json!({
            "reviewers": { "nodes": reviewers }, "detailedMergeStatus": status,
        })))
    };
    let joe = read(
        &[
            ("me", json!("APPROVED")),
            ("joe", json!("REQUESTED_CHANGES")),
        ],
        "DRAFT_STATUS",
    );
    assert_eq!(joe.changes_requested, Some(true));
    assert_eq!(joe.own_review, Some(ReviewState::Approved));

    let hidden = read(&[], "REQUESTED_CHANGES");
    assert_eq!(
        (hidden.changes_requested, hidden.own_review),
        (Some(true), None)
    );

    for unknown in [Value::Null, json!("BRAND_NEW")] {
        let unknown = read(&[("me", unknown)], "MERGEABLE");
        assert_eq!(unknown.changes_requested, None);
    }
    let new = read(&[("me", json!("BRAND_NEW"))], "MERGEABLE");
    assert_eq!(new.own_review, Some(ReviewState::Other("BRAND_NEW".into())));

    // GitLab has cut the list off, perhaps before somebody who wants changes.
    let many: Vec<(&str, Value)> = (0..20).map(|_| ("x", json!("APPROVED"))).collect();
    assert_eq!(read(&many, "MERGEABLE").changes_requested, None);
}

#[test]
fn dependency_bot_is_known_without_the_flag_of_the_host() {
    let from = |author: Value| read_one(node_with(json!({ "author": author })));
    let renovate = from(json!({ "username": "srv.renovate" }));
    assert!(renovate.is_from_dependency_bot());
    assert_eq!(renovate.author.expect("author").bot, None);

    let other_bot = from(json!({ "username": "release-helper", "bot": true }));
    assert!(!other_bot.is_from_dependency_bot());
    assert!(!from(Value::Null).is_from_dependency_bot());
}

#[test]
fn missing_facts_are_unknown() {
    let mut bare = node(42);
    let fields = bare.as_object_mut().expect("object");
    for name in [
        "draft",
        "diffHeadSha",
        "approved",
        "approvalsRequired",
        "approvalsLeft",
        "approvedBy",
        "detailedMergeStatus",
        "conflicts",
        "headPipeline",
        "reviewers",
        "updatedAt",
        "mergedAt",
    ] {
        fields.remove(name);
    }

    let merge_request = read_one(bare);

    assert_eq!(merge_request.approval, Approval::default());
    assert_eq!(merge_request.approval.is_given(), None);
    assert_eq!(merge_request.draft, None);
    assert_eq!(merge_request.head_commit, None);
    assert_eq!(merge_request.changes_requested, None);
    assert_eq!(merge_request.own_review, None);
    assert_eq!(merge_request.pipeline, None);
    assert_eq!(merge_request.merge_status, None);
    assert_eq!(merge_request.conflicts, None);
    assert_eq!(merge_request.updated_at, None);
}

fn unknown_field(name: &str) -> Value {
    json!({
        "message": format!("Field '{name}' doesn't exist on type 'MergeRequest'"),
        "extensions": { "code": "undefinedField", "typeName": "MergeRequest", "fieldName": name },
    })
}

#[test]
fn fields_that_the_host_does_not_have_are_left_out() {
    let rejected = json!({ "errors": [unknown_field("approvalsLeft"), unknown_field("bot")] });
    let mut old = node(42);
    old.as_object_mut().expect("object").remove("approvalsLeft");
    for first in [
        answer(rejected.clone()),
        failure(&rejected.to_string(), "glab: Field 'bot' doesn't exist"),
    ] {
        let next = data(&[(REVIEW, page_before(Some("c1"), [old.clone()]))]);
        let glab = Glab::new([first, answer(next), answer(data(&[]))]);

        let found = glab.read().expect("read");

        assert!(found.is_complete());
        assert_eq!(found.merge_requests[0].approval.left, None);
        let query = |call: usize| glab.calls()[call][5].clone();
        assert!(query(0).contains("approvalsLeft") && query(0).contains("bot"));
        for call in [1, 2] {
            assert!(!query(call).contains("approvalsLeft") && !query(call).contains("bot"));
            assert!(query(call).contains("approvalsRequired"));
        }
    }
}

#[test]
fn missing_field_that_is_needed_is_an_error() {
    let glab = Glab::new([answer(json!({ "errors": [unknown_field("iid")] }))]);
    let error = glab.read().expect_err("no numbers");
    assert!(
        matches!(&error, RemoteError::Failed(text) if text.contains("'iid'")),
        "{error}"
    );
}

#[test]
fn second_page_is_asked_for_only_where_there_is_one() {
    let first = data(&[
        (AUTHORED, page([node(1)])),
        (REVIEW, page_before(Some("c1"), [node(2)])),
    ]);
    let mut second = data(&[(REVIEW, page([node(3)]))]);
    let user = second["data"]["currentUser"].as_object_mut().expect("user");
    user.remove(AUTHORED);
    user.remove(ASSIGNED);
    let glab = Glab::new([answer(first), answer(second)]);

    let found = glab.read().expect("read");

    assert!(found.is_complete());
    let numbers: Vec<u64> = found.merge_requests.iter().map(|mr| mr.number).collect();
    assert_eq!(numbers, [1, 2, 3]);
    assert_eq!(
        glab.variables(1),
        [
            "first=50",
            "people=20",
            "withAuthored=false",
            "withAssigned=false",
            "withReview=true",
            "review=c1"
        ]
    );
}

#[test]
fn failure_on_a_later_page_is_no_answer() {
    let first = data(&[(REVIEW, page_before(Some("c1"), [node(1)]))]);
    let glab = Glab::new([answer(first), failure("", "dial tcp: i/o timeout")]);
    let error = glab.read().expect_err("half an answer");
    assert!(matches!(error, RemoteError::Unreachable { .. }), "{error}");
}

#[test]
fn reading_ends_at_the_page_limit_and_says_so() {
    let pages = (0..10).map(|n| {
        let cursor = format!("c{n}");
        answer(data(&[(REVIEW, page_before(Some(&cursor), [node(n)]))]))
    });
    let glab = Glab::new(pages);

    let found = glab.read().expect("read");

    assert_eq!(glab.calls().len(), 10);
    assert_eq!(found.merge_requests.len(), 10);
    let reason = found.incomplete.expect("incomplete");
    assert!(reason.contains("more than 500"), "{reason}");
}

#[test]
fn answers_with_gaps_are_incomplete() {
    let endless = page_before(Some("c1"), [node(1)]);
    let no_cursor = json!({ "pageInfo": { "hasNextPage": true, "endCursor": null }, "nodes": [] });
    let no_page_info = json!({ "nodes": [node(1)] });
    let no_nodes = json!({ "pageInfo": { "hasNextPage": false } });
    let mut unnamed = node(1);
    unnamed["targetProject"] = Value::Null;
    for (gap, list, calls) in [
        ("same cursor again", endless, 2),
        ("no cursor", no_cursor, 1),
        ("no page info", no_page_info, 1),
        ("no nodes", no_nodes, 1),
        ("no list", Value::Null, 1),
        ("hidden node", page([Value::Null, node(1)]), 1),
        ("no project", page([unnamed]), 1),
    ] {
        let glab = Glab::new((0..calls).map(|_| answer(data(&[(REVIEW, list.clone())]))));
        let found = glab.read().expect(gap);
        assert!(!found.is_complete(), "{gap}");
        assert_eq!(glab.calls().len(), calls, "{gap}");
    }
}

#[test]
fn errors_beside_data_make_it_incomplete() {
    let node = node_with(json!({ "headPipeline": null }));
    let mut body = data(&[(REVIEW, page([node]))]);
    body["errors"] = json!([{ "message": "Timeout on https://me:s3cret@git.example.com/x" }]);
    // `glab` can fail although it prints the answer.
    for output in [
        answer(body.clone()),
        failure(&body.to_string(), "glab: Timeout"),
    ] {
        let found = Glab::new([output]).read().expect("some data");
        assert_eq!(found.merge_requests[0].pipeline, None, "perhaps it failed");
        let reason = found.incomplete.expect("incomplete");
        assert!(reason.contains("Timeout"), "{reason}");
        assert!(!reason.contains("s3cret"), "{reason}");
    }
}

#[test]
fn graphql_error_with_http_200_is_an_error() {
    let body = json!({ "errors": [{ "message": "Query has complexity of 301" }] });
    for output in [
        answer(body.clone()),
        answer(json!({ "data": null, "errors": body["errors"] })),
        failure(&body.to_string(), "glab: Query has complexity of 301"),
    ] {
        let error = Glab::new([output]).read().expect_err("no data");
        assert!(
            matches!(&error, RemoteError::Failed(text) if text.contains("complexity of 301")),
            "{error:?}"
        );
    }
    for output in [answer(json!({})), answer(json!([])), failure("<html>", "")] {
        let error = Glab::new([output]).read().expect_err("no data");
        assert!(matches!(error, RemoteError::Failed(_)), "{error:?}");
    }
}

/// Titles are written by other people.
#[test]
fn words_in_a_title_do_not_decide_what_went_wrong() {
    let title = "Fix 404 Not Found, no such host, 429 Too Many Requests, 401 Unauthorized";
    let body = data(&[(REVIEW, page([node_with(json!({ "title": title }))]))]);
    let output = failure(&body.to_string(), "glab: exploded");
    let error = Glab::new([output]).read().expect_err("failed");
    assert!(
        matches!(&error, RemoteError::Failed(text) if text.contains("exploded")),
        "{error:?}"
    );
}

#[test]
fn answer_that_is_far_too_long_is_not_parsed() {
    let mut body = data(&[]);
    body["padding"] = json!("x".repeat(9 * 1024 * 1024));
    let error = Glab::new([answer(body)]).read().expect_err("too long");
    assert!(error.to_string().contains("too long"), "{error}");
}

#[test]
fn kinds_of_failure_are_told_apart() {
    let kind = |error: &RemoteError| match error {
        RemoteError::CliMissing { .. } => "cli missing",
        RemoteError::NotAuthenticated { .. } => "no login",
        RemoteError::Unreachable { .. } => "unreachable",
        RemoteError::RateLimited { .. } => "rate limited",
        RemoteError::Failed(_) => "failed",
        RemoteError::NotFound(_) => "not found",
        RemoteError::Unsupported { .. } => "unsupported",
    };
    let anonymous = || answer(json!({ "data": { "currentUser": null, "project": null } }));
    type MakeOutput = Box<dyn Fn() -> std::io::Result<CommandOutput>>;
    let fail = |stderr: &'static str| -> MakeOutput { Box::new(move || failure("", stderr)) };
    let outputs: Vec<(MakeOutput, &str)> = vec![
        (
            Box::new(|| Err(std::io::ErrorKind::NotFound.into())),
            "cli missing",
        ),
        (
            Box::new(|| Err(std::io::ErrorKind::TimedOut.into())),
            "unreachable",
        ),
        (Box::new(anonymous), "no login"),
        (fail("glab: Invalid token (HTTP 401)"), "no login"),
        (
            fail(
                "Post \"https://git.example.com/oauth/token\": dial tcp: lookup git.example.com: no such host",
            ),
            "unreachable",
        ),
        (
            fail("oauth2: cannot fetch token: 429 Too Many Requests\nResponse: Retry later"),
            "rate limited",
        ),
        // The host has no GraphQL. That says nothing about a merge request.
        (fail("glab: 404 Not Found (HTTP 404)"), "failed"),
        (fail("glab: Bad Gateway (HTTP 502)"), "failed"),
    ];
    for (output, expected) in outputs {
        let error = Glab::new([output()]).read().expect_err(expected);
        assert_eq!(kind(&error), expected, "{error:?}");
        let error = Glab::new([output()]).outcome().expect_err(expected);
        assert_eq!(kind(&error), expected, "outcome: {error:?}");
    }
}

fn outcome_of(project: Value) -> std::io::Result<CommandOutput> {
    answer(json!({ "data": { "currentUser": { "username": "me" }, "project": project } }))
}

#[test]
fn outcome_of_a_merged_and_of_a_closed_merge_request() {
    let time = "2026-01-02T04:04:05+01:00";
    let read = |state: &str, merged: Value, closed: Value| {
        let glab = Glab::new([outcome_of(json!({ "mergeRequest": {
            "iid": "42", "state": state, "mergedAt": merged, "closedAt": closed, "updatedAt": time,
        } }))]);
        let outcome = glab.outcome().expect("outcome");
        assert_eq!(glab.variables(0), ["project=acme/platform", "number=42"]);
        assert_eq!(outcome.updated_at, Some(UPDATED_AT));
        (outcome.state, outcome.merged_at, outcome.closed_at)
    };
    assert_eq!(
        read("merged", json!(time), Value::Null),
        (MergeRequestState::Merged, Some(UPDATED_AT), None)
    );
    assert_eq!(
        read("closed", Value::Null, json!(time)),
        (MergeRequestState::Closed, None, Some(UPDATED_AT))
    );
    for (raw, expected) in [
        ("opened", MergeRequestState::Open),
        ("locked", MergeRequestState::Merging),
        ("archived", MergeRequestState::Other("archived".into())),
    ] {
        let (state, ..) = read(raw, Value::Null, Value::Null);
        assert_eq!(state, expected);
    }
}

#[test]
fn gone_merge_request_is_not_found_and_not_closed() {
    for project in [Value::Null, json!({ "mergeRequest": null })] {
        let error = Glab::new([outcome_of(project)]).outcome();
        assert_eq!(error, Err(RemoteError::NotFound("acme/platform!42".into())));
    }
}

#[test]
fn outcome_that_is_not_clear_is_an_error() {
    let with_error = json!({
        "data": { "currentUser": { "username": "me" }, "project": null },
        "errors": [{ "message": "Timeout" }],
    });
    for output in [
        answer(with_error),
        answer(json!({ "data": { "currentUser": { "username": "me" } } })),
        outcome_of(json!({})),
        outcome_of(json!({ "mergeRequest": {} })),
    ] {
        let error = Glab::new([output]).outcome().expect_err("not clear");
        assert!(matches!(error, RemoteError::Failed(_)), "{error:?}");
    }
}

#[test]
fn github_is_not_supported_yet() {
    let glab = Glab::new([]);
    let provider = GhGlabProvider::with_runner(&glab);
    let host = RemoteHost {
        provider: RemoteProvider::Github,
        host: "github.com".into(),
    };
    let unsupported = RemoteError::Unsupported {
        host: "github.com".into(),
    };
    let open = provider.open_merge_requests(&host, &|| true);
    assert_eq!(open, Err(unsupported.clone()));
    let outcome = provider.merge_request_outcome(&host, "acme/web", 1, &|| true);
    assert_eq!(outcome, Err(unsupported));
}

#[test]
fn answer_without_a_readable_user_is_an_error() {
    let error = json!([{ "path": ["currentUser"] }]);
    for body in [
        json!({ "data": {} }),
        json!({ "data": { "currentUser": {} } }),
        json!({ "data": { "currentUser": null }, "errors": error }),
    ] {
        let error = Glab::new([answer(body)]).read().expect_err("nobody");
        assert!(matches!(error, RemoteError::Failed(_)), "{error:?}");
    }
}

#[test]
fn numbers_and_times_that_cannot_be_read() {
    let odd = read_one(node_with(json!({ "iid": 7, "updatedAt": "yesterday" })));
    assert_eq!((odd.number, odd.updated_at), (7, None));

    let unnumbered = page([node_with(json!({ "iid": "x" }))]);
    let found = Glab::new([answer(data(&[(REVIEW, unnumbered)]))]).read();
    let found = found.expect("read");
    assert!(found.merge_requests.is_empty() && !found.is_complete());
}

#[test]
fn many_errors_give_a_short_reason() {
    let mut body = data(&[]);
    body["errors"] = (0..150)
        .map(|n| json!({ "message": format!("e{n}") }))
        .collect();
    let reason = Glab::new([answer(body)]).read().expect("read").incomplete;
    let reason = reason.expect("incomplete");
    assert!(reason.ends_with("e0; e1; e2; and 147 more"), "{reason}");
}
