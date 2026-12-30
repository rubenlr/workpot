//! Merge requests of GitLab through a fake `glab`. All data is invented.

#![allow(clippy::disallowed_methods)]

mod mr_hosts;

use mr_hosts::gitlab::{ASSIGNED, AUTHORED, REVIEW, data, host, node, page, page_before};
use mr_hosts::{Cli, Output, UPDATED_AT, answer, failure, kind, with};
use serde_json::{Value, json};
use workpot_core::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestState, MergeStatus, PipelineState, ProjectRef,
    ReviewState, Roles,
};
use workpot_core::infra::remote_provider::RemoteError;

fn glab(answers: impl IntoIterator<Item = Output>) -> Cli {
    Cli::new(host(), answers)
}

fn node_with(changes: Value) -> Value {
    with(node(42), changes)
}

/// The one merge request of a complete answer with only `node`.
fn read_one(node: Value) -> MergeRequestInfo {
    let found = glab([answer(data(&[(REVIEW, page([node]))]))])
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
            target_branch: Some("main".into()),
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
            pipeline_url: Some("https://git.example.com/acme/platform/-/pipelines/7".into()),
            merge_status: Some(MergeStatus::NotApproved),
            conflicts: Some(false),
            open_discussions: None,
            updated_at: Some(UPDATED_AT),
            merged_at: None,
        }
    );
}

#[test]
fn one_call_reads_all_lists_and_values_go_in_variables() {
    let glab = glab([answer(data(&[]))]);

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
    let found = glab([answer(data(&[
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
    let other = json!({ "fullPath": "acme/tools" });
    let found = glab([answer(data(&[(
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
fn page_of_the_pipeline_is_on_the_host_of_the_merge_request() {
    let page = |web_url: &str, pipeline: Value| {
        let node = node_with(json!({ "webUrl": web_url, "headPipeline": pipeline }));
        read_one(node).pipeline_page()
    };
    let web_url = "http://git.example.com:8080/git/acme/platform/-/merge_requests/42";
    let path = "/git/acme/platform/-/pipelines/7";
    assert_eq!(
        page(web_url, json!({ "status": "FAILED", "path": path })),
        format!("http://git.example.com:8080{path}")
    );
    for unusable in [json!(null), json!(""), json!(".evil.example.com/x")] {
        assert_eq!(
            page(web_url, json!({ "status": "FAILED", "path": unusable })),
            format!("{web_url}/pipelines")
        );
    }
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
        let glab = glab([first, answer(next), answer(data(&[]))]);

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
    let glab = glab([answer(json!({ "errors": [unknown_field("iid")] }))]);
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
    let glab = glab([answer(first), answer(second)]);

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
    let glab = glab([answer(first), failure("", "dial tcp: i/o timeout")]);
    let error = glab.read().expect_err("half an answer");
    assert!(matches!(error, RemoteError::Unreachable { .. }), "{error}");
}

#[test]
fn reading_ends_at_the_page_limit_and_says_so() {
    let pages = (0..10).map(|n| {
        let cursor = format!("c{n}");
        answer(data(&[(REVIEW, page_before(Some(&cursor), [node(n)]))]))
    });
    let glab = glab(pages);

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
        let glab = glab((0..calls).map(|_| answer(data(&[(REVIEW, list.clone())]))));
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
        let found = glab([output]).read().expect("some data");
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
        let error = glab([output]).read().expect_err("no data");
        assert!(
            matches!(&error, RemoteError::Failed(text) if text.contains("complexity of 301")),
            "{error:?}"
        );
    }
    for output in [answer(json!({})), answer(json!([])), failure("<html>", "")] {
        let error = glab([output]).read().expect_err("no data");
        assert!(matches!(error, RemoteError::Failed(_)), "{error:?}");
    }
}

/// Titles are written by other people.
#[test]
fn words_in_a_title_do_not_decide_what_went_wrong() {
    let title = "Fix 404 Not Found, no such host, 429 Too Many Requests, 401 Unauthorized";
    let body = data(&[(REVIEW, page([node_with(json!({ "title": title }))]))]);
    let output = failure(&body.to_string(), "glab: exploded");
    let error = glab([output]).read().expect_err("failed");
    assert!(
        matches!(&error, RemoteError::Failed(text) if text.contains("exploded")),
        "{error:?}"
    );
}

#[test]
fn answer_that_is_far_too_long_is_not_parsed() {
    let mut body = data(&[]);
    body["padding"] = json!("x".repeat(9 * 1024 * 1024));
    let error = glab([answer(body)]).read().expect_err("too long");
    assert!(error.to_string().contains("too long"), "{error}");
}

#[test]
fn kinds_of_failure_are_told_apart() {
    let anonymous = || answer(json!({ "data": { "currentUser": null, "project": null } }));
    type MakeOutput = Box<dyn Fn() -> Output>;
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
        let error = glab([output()]).read().expect_err(expected);
        assert_eq!(kind(&error), expected, "{error:?}");
        let error = glab([output()]).outcome().expect_err(expected);
        assert_eq!(kind(&error), expected, "outcome: {error:?}");
    }
}

fn outcome_of(project: Value) -> Output {
    answer(json!({ "data": { "currentUser": { "username": "me" }, "project": project } }))
}

#[test]
fn outcome_of_a_merged_and_of_a_closed_merge_request() {
    let time = "2026-01-02T04:04:05+01:00";
    let read = |state: &str, merged: Value, closed: Value| {
        let glab = glab([outcome_of(json!({ "mergeRequest": {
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
        let error = glab([outcome_of(project)]).outcome();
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
        let error = glab([output]).outcome().expect_err("not clear");
        assert!(matches!(error, RemoteError::Failed(_)), "{error:?}");
    }
}

#[test]
fn answer_without_a_readable_user_is_an_error() {
    let error = json!([{ "path": ["currentUser"] }]);
    for body in [
        json!({ "data": {} }),
        json!({ "data": { "currentUser": {} } }),
        json!({ "data": { "currentUser": null }, "errors": error }),
    ] {
        let error = glab([answer(body)]).read().expect_err("nobody");
        assert!(matches!(error, RemoteError::Failed(_)), "{error:?}");
    }
}

#[test]
fn numbers_and_times_that_cannot_be_read() {
    let odd = read_one(node_with(json!({ "iid": 7, "updatedAt": "yesterday" })));
    assert_eq!((odd.number, odd.updated_at), (7, None));

    let unnumbered = page([node_with(json!({ "iid": "x" }))]);
    let found = glab([answer(data(&[(REVIEW, unnumbered)]))]).read();
    let found = found.expect("read");
    assert!(found.merge_requests.is_empty() && !found.is_complete());
}

#[test]
fn many_errors_give_a_short_reason() {
    let mut body = data(&[]);
    body["errors"] = (0..150)
        .map(|n| json!({ "message": format!("e{n}") }))
        .collect();
    let reason = glab([answer(body)]).read().expect("read").incomplete;
    let reason = reason.expect("incomplete");
    assert!(reason.ends_with("e0; e1; e2; and 147 more"), "{reason}");
}

#[test]
fn url_of_the_project_is_the_one_before_the_merge_request() {
    let url = "https://git.example.com/gitlab/acme/platform/libs/api";
    let found = read_one(node_with(json!({
        "targetProject": { "fullPath": "acme/platform/libs/api" },
        "webUrl": format!("{url}/-/merge_requests/42"),
    })));
    assert_eq!(found.target_project.web_url.as_deref(), Some(url));
}
