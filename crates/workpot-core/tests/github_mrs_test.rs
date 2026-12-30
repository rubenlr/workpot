//! Pull requests of GitHub through a fake `gh`. All data is invented.

#![allow(clippy::disallowed_methods)]

mod mr_hosts;

use mr_hosts::github::{
    ASSIGNED, AUTHORED, REQUESTED, REVIEWED, data, host, list, node, page, requests, review,
    reviews, team_request, threads,
};
use mr_hosts::{Cli, Output, UPDATED_AT, answer, failure, kind, with};
use serde_json::{Value, json};
use workpot_core::domain::config::{RemoteHost, RemoteProvider};
use workpot_core::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestState, MergeStatus, PipelineState, ProjectRef,
    ReviewState, Roles,
};
use workpot_core::infra::remote_provider::RemoteError;

fn gh(answers: impl IntoIterator<Item = Output>) -> Cli {
    Cli::new(host(), answers)
}

fn node_with(changes: Value) -> Value {
    with(node(42), changes)
}

/// The one pull request of a complete answer in which `node` is found by one search.
fn read_from(search: &str, node: Value) -> MergeRequestInfo {
    let found = gh([answer(data(&[(search, page([node]))]))]);
    let found = found.read().expect("read");
    assert_eq!(found.incomplete, None);
    let [pull_request] = found.merge_requests.try_into().expect("one");
    pull_request
}

fn read_with(changes: Value) -> MergeRequestInfo {
    read_from(REQUESTED, node_with(changes))
}

#[test]
fn pull_request_to_review_has_all_facts() {
    let project = ProjectRef {
        path: "acme/platform".into(),
        web_url: Some("https://github.com/acme/platform".into()),
    };
    assert_eq!(
        read_from(REQUESTED, node(42)),
        MergeRequestInfo {
            host: host(),
            target_project: project.clone(),
            number: 42,
            title: "ABC-123 Add a cache".into(),
            web_url: "https://github.com/acme/platform/pull/42".into(),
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
            roles: Roles::REVIEWER,
            approval: Approval {
                approved: Some(false),
                required: None,
                left: None,
                approved_by: Some(vec!["joe".into()]),
            },
            changes_requested: Some(false),
            own_review: Some(ReviewState::Unreviewed),
            pipeline: Some(PipelineState::Success),
            pipeline_url: None,
            merge_status: Some(MergeStatus::NotApproved),
            conflicts: Some(false),
            open_discussions: Some(false),
            updated_at: Some(UPDATED_AT),
            merged_at: None,
        }
    );
}

#[test]
fn one_call_runs_all_searches() {
    let gh = gh([answer(data(&[]))]);

    let found = gh.read().expect("read");

    assert_eq!((found.user.as_str(), found.is_complete()), ("me", true));
    let calls = gh.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0][..4],
        ["api", "graphql", "--hostname", "github.com"]
    );
    for search in [
        "is:pr is:open archived:false author:@me ",
        "is:pr is:open archived:false assignee:@me ",
        "is:pr is:open archived:false review-requested:@me -author:@me ",
        "is:pr is:open archived:false reviewed-by:@me -author:@me ",
    ] {
        assert!(calls[0][5].contains(search), "{search}");
    }
    assert_eq!(
        gh.variables(0),
        [
            "first=50",
            "people=20",
            "withAuthored=true",
            "withAssigned=true",
            "withReview=true",
            "withReviewed=true"
        ]
    );
}

#[test]
fn github_enterprise_is_asked_by_its_host_name() {
    let host = RemoteHost {
        provider: RemoteProvider::Github,
        host: "git.example.com".into(),
    };
    let not_found = json!({ "message": "Could not resolve", "type": "NOT_FOUND" });
    let body = json!({ "data": { "repository": null }, "errors": [not_found] });
    let gh = Cli::new(host, [answer(data(&[])), answer(body)]);
    gh.read().expect("read");
    gh.outcome().expect_err("gone");
    for call in gh.calls() {
        assert_eq!(call[2..4], ["--hostname", "git.example.com"]);
    }
}

#[test]
fn pull_request_with_several_roles_is_one_entry() {
    let own = || {
        with(
            node(1),
            json!({ "author": { "__typename": "User", "login": "me" }, "reviewRequests": requests(&[]) }),
        )
    };
    let found = gh([answer(data(&[
        (AUTHORED, page([own()])),
        (ASSIGNED, page([own(), node(2)])),
        (REQUESTED, page([node(2), node(3)])),
        (REVIEWED, page([node(3), node(4)])),
    ]))])
    .read()
    .expect("read");

    let roles: Vec<(u64, Roles)> = found
        .merge_requests
        .iter()
        .map(|mr| (mr.number, mr.roles))
        .collect();
    assert_eq!(
        roles,
        [
            (1, Roles::AUTHOR.and(Roles::ASSIGNEE)),
            (2, Roles::ASSIGNEE.and(Roles::REVIEWER)),
            (3, Roles::REVIEWER),
            (4, Roles::REVIEWER),
        ]
    );
}

#[test]
fn fork_deleted_fork_and_deleted_account() {
    let fork = read_with(json!({
        "headRepository": { "nameWithOwner": "jane/platform", "url": "https://github.com/jane/platform" },
    }));
    assert_eq!(fork.source_project.expect("fork").path, "jane/platform");
    assert_eq!(fork.target_project.path, "acme/platform");

    let orphan = read_with(json!({ "headRepository": null, "author": null }));
    assert_eq!((orphan.source_project, orphan.author), (None, None));
}

#[test]
fn checks_give_the_pipeline() {
    let pipeline = |rollup: Value| read_with(json!({ "statusCheckRollup": rollup })).pipeline;
    for (raw, expected) in [
        ("SUCCESS", PipelineState::Success),
        ("FAILURE", PipelineState::Failed),
        ("ERROR", PipelineState::Failed),
        ("PENDING", PipelineState::InProgress),
        ("EXPECTED", PipelineState::InProgress),
        ("BRAND_NEW", PipelineState::Other("BRAND_NEW".into())),
    ] {
        assert_eq!(pipeline(json!({ "state": raw })), Some(expected));
    }
    assert_eq!(pipeline(Value::Null), Some(PipelineState::Absent));
    assert_eq!(pipeline(json!({})), None);
}

#[test]
fn review_that_is_not_required_is_not_an_approval() {
    let read = |verdicts: Value| {
        let changes = json!({ "reviewDecision": null, "latestOpinionatedReviews": verdicts });
        read_with(changes).approval
    };
    let nobody = read(reviews(&[]));
    assert_eq!(nobody.approved, Some(true));
    assert_eq!((nobody.required, nobody.left), (Some(0), Some(0)));
    assert_eq!(nobody.is_given(), Some(false));
    assert_eq!(read(reviews(&[("joe", "APPROVED")])).is_given(), Some(true));
    for state in ["DISMISSED", "COMMENTED", "CHANGES_REQUESTED", "BRAND_NEW"] {
        let approval = read(reviews(&[("joe", state)]));
        assert_eq!(approval.is_given(), Some(false), "{state}");
    }
}

#[test]
fn approval_counts_only_from_people_who_may_push() {
    let approval = |can_push: Value, decision: &str| {
        let stranger = with(
            review("joe", "APPROVED"),
            json!({ "authorCanPushToRepository": can_push }),
        );
        let changes = json!({
            "reviewDecision": decision, "latestOpinionatedReviews": list(vec![stranger]),
        });
        read_with(changes).approval
    };
    assert_eq!(
        approval(json!(false), "REVIEW_REQUIRED").is_given(),
        Some(false)
    );
    assert_eq!(approval(Value::Null, "REVIEW_REQUIRED").is_given(), None);
    // GitHub counts an approval that is not in the list.
    let hidden = approval(json!(false), "APPROVED");
    assert_eq!((hidden.approved, hidden.is_given()), (Some(true), None));
}

#[test]
fn list_of_reviews_that_was_cut_off_proves_no_absence() {
    let cut = |verdicts: &[(&str, &str)]| {
        let mut reviews = reviews(verdicts);
        reviews["totalCount"] = json!(21);
        read_from(
            REVIEWED,
            node_with(json!({
                "latestOpinionatedReviews": reviews,
                "reviewRequests": requests(&[]),
                "viewerLatestReview": { "state": "COMMENTED" },
            })),
        )
    };
    let none = cut(&[("joe", "DISMISSED")]);
    assert_eq!(none.approval.is_given(), None);
    assert_eq!(none.changes_requested, None);
    assert_eq!(none.own_review, None);
    let some = cut(&[("joe", "APPROVED"), ("ann", "CHANGES_REQUESTED")]);
    assert_eq!(some.approval.is_given(), Some(true));
    assert_eq!(some.changes_requested, Some(true));
}

#[test]
fn changes_requested_until_a_new_review_is_asked_for() {
    let read = |decision: Value, verdict: Value, asked: Value| {
        let changes = json!({
            "reviewDecision": decision,
            "latestOpinionatedReviews": list(vec![verdict]),
            "reviewRequests": asked,
        });
        read_with(changes).changes_requested
    };
    let refusal = || review("Joe", "CHANGES_REQUESTED");
    let refusal_with =
        |can_push: Value| with(refusal(), json!({ "authorCanPushToRepository": can_push }));

    assert_eq!(read(Value::Null, refusal(), requests(&["me"])), Some(true));
    assert_eq!(
        read(Value::Null, refusal(), requests(&["joe"])),
        Some(false)
    );
    // GitHub's own word is final.
    let decision = json!("CHANGES_REQUESTED");
    assert_eq!(read(decision, refusal(), requests(&["joe"])), Some(true));
    let stranger = refusal_with(json!(false));
    assert_eq!(read(Value::Null, stranger, requests(&[])), Some(false));
    let unknown = refusal_with(Value::Null);
    assert_eq!(read(Value::Null, unknown, requests(&[])), None);
    let odd = json!("BRAND_NEW");
    assert_eq!(read(odd, refusal(), requests(&["joe"])), None);
    let new = review("joe", "BRAND_NEW");
    assert_eq!(read(Value::Null, new, requests(&[])), None);
}

/// What the user gave last, and what is asked for now.
#[test]
fn own_review_comes_from_the_last_verdict_and_the_requests() {
    let read = |search: &str, verdict: Option<&str>, last: Option<&str>, asked: Value| {
        let own: Vec<(&str, &str)> = verdict.iter().map(|state| ("me", *state)).collect();
        let node = node_with(json!({
            "latestOpinionatedReviews": reviews(&own),
            "viewerLatestReview": last.map(|state| json!({ "state": state })),
            "reviewRequests": asked,
        }));
        let pull_request = read_from(search, node);
        assert!(pull_request.roles.reviewer);
        pull_request.own_review.expect("known")
    };
    let nobody = || requests(&[]);
    let approved = Some("APPROVED");

    for (verdict, last, expected) in [
        (approved, approved, ReviewState::Approved),
        (approved, Some("COMMENTED"), ReviewState::Approved),
        (approved, Some("PENDING"), ReviewState::Approved),
        (
            Some("CHANGES_REQUESTED"),
            Some("COMMENTED"),
            ReviewState::RequestedChanges,
        ),
        (Some("DISMISSED"), None, ReviewState::Unapproved),
        (None, Some("DISMISSED"), ReviewState::Unapproved),
        (None, Some("COMMENTED"), ReviewState::Reviewed),
        (None, Some("PENDING"), ReviewState::Started),
        (
            None,
            Some("BRAND_NEW"),
            ReviewState::Other("BRAND_NEW".into()),
        ),
    ] {
        assert_eq!(
            read(REVIEWED, verdict, last, nobody()),
            expected,
            "{verdict:?} {last:?}"
        );
    }

    // Asked again, in person or through a team.
    for asked in [requests(&["Me"]), team_request()] {
        let own = read(REQUESTED, approved, approved, asked);
        assert_eq!(own, ReviewState::Unreviewed);
    }
    let direct = read(REVIEWED, approved, approved, requests(&["me"]));
    assert_eq!(direct, ReviewState::Unreviewed);
    let started = read(REQUESTED, None, Some("PENDING"), requests(&["me"]));
    assert_eq!(started, ReviewState::Started);

    // The search is behind: nobody is asked any more.
    let outdated = read(REQUESTED, approved, approved, nobody());
    assert_eq!(outdated, ReviewState::Approved);
    let unclear = read(REQUESTED, None, None, nobody());
    assert_eq!(unclear, ReviewState::Unreviewed);
}

/// Another team is asked, which only the search can tell apart from a team of the user.
#[test]
fn request_to_a_team_counts_in_whatever_order_the_searches_find_it() {
    let node = || {
        node_with(json!({
            "latestOpinionatedReviews": reviews(&[("me", "APPROVED")]),
            "reviewRequests": team_request(),
        }))
    };
    let other_team = read_from(REVIEWED, node());
    assert_eq!(other_team.own_review, Some(ReviewState::Approved));

    for searches in [[REQUESTED, REVIEWED], [ASSIGNED, REQUESTED]] {
        let lists = searches.map(|search| (search, page([node()])));
        let found = gh([answer(data(&lists))]).read().expect("read");
        assert_eq!(found.merge_requests.len(), 1);
        let own = &found.merge_requests[0].own_review;
        assert_eq!(*own, Some(ReviewState::Unreviewed), "{searches:?}");
    }
}

#[test]
fn comments_on_an_own_pull_request_are_no_review() {
    let own = read_from(
        AUTHORED,
        node_with(json!({
            "author": { "__typename": "User", "login": "me" },
            "viewerLatestReview": { "state": "COMMENTED" },
            "reviewRequests": requests(&["joe"]),
        })),
    );
    assert_eq!((own.roles, own.own_review), (Roles::AUTHOR, None));
}

#[test]
fn merge_status_is_not_guessed() {
    let read = |status: &str, decision: Value| {
        read_with(json!({ "mergeStateStatus": status, "reviewDecision": decision })).merge_status
    };
    for (status, expected) in [
        ("CLEAN", MergeStatus::Mergeable),
        ("HAS_HOOKS", MergeStatus::Mergeable),
        ("UNSTABLE", MergeStatus::Mergeable),
        ("UNKNOWN", MergeStatus::Checking),
        ("DRAFT", MergeStatus::Draft),
        ("DIRTY", MergeStatus::Conflicts),
        ("BEHIND", MergeStatus::NeedsRebase),
        ("BLOCKED", MergeStatus::Other("BLOCKED".into())),
        ("BRAND_NEW", MergeStatus::Other("BRAND_NEW".into())),
    ] {
        assert_eq!(read(status, json!("APPROVED")), Some(expected), "{status}");
    }
    for (decision, expected) in [
        ("REVIEW_REQUIRED", MergeStatus::NotApproved),
        ("CHANGES_REQUESTED", MergeStatus::ChangesRequested),
        ("BRAND_NEW", MergeStatus::Other("BLOCKED".into())),
    ] {
        assert_eq!(read("BLOCKED", json!(decision)), Some(expected));
    }
}

#[test]
fn conflicts_are_unknown_until_github_has_checked() {
    for (mergeable, expected) in [
        ("MERGEABLE", Some(false)),
        ("CONFLICTING", Some(true)),
        ("UNKNOWN", None),
        ("BRAND_NEW", None),
    ] {
        let found = read_with(json!({ "mergeable": mergeable }));
        assert_eq!(found.conflicts, expected, "{mergeable}");
    }
}

#[test]
fn discussions_that_were_not_read_are_not_resolved() {
    let read = |threads: Value| read_with(json!({ "reviewThreads": threads })).open_discussions;
    let of_many = |resolved: &[bool]| with(threads(resolved), json!({ "totalCount": 51 }));

    assert_eq!(read(threads(&[])), Some(false));
    assert_eq!(read(threads(&[true, true])), Some(false));
    assert_eq!(read(threads(&[true, false])), Some(true));
    assert_eq!(read(of_many(&[true; 50])), None);
    assert_eq!(read(of_many(&[true, false])), Some(true));
    assert_eq!(read(Value::Null), None);
    let hidden = list(vec![Value::Null, json!({ "isResolved": true })]);
    assert_eq!(read(hidden), None);
}

#[test]
fn kinds_of_authors() {
    let from = |kind: &str, login: &str| {
        read_with(json!({ "author": { "__typename": kind, "login": login } }))
    };
    for (kind, login, is_bot, is_dependency_bot) in [
        ("Bot", "dependabot", true, true),
        ("Bot", "dependabot[bot]", true, true),
        ("Bot", "renovate", true, true),
        ("User", "acme-renovate", false, true),
        ("Bot", "github-actions", true, false),
        ("Mannequin", "jane", false, false),
    ] {
        let pull_request = from(kind, login);
        let is_known = pull_request.is_from_dependency_bot();
        assert_eq!(is_known, is_dependency_bot, "{login}");
        assert_eq!(pull_request.author.expect("author").bot, Some(is_bot));
    }
}

#[test]
fn missing_facts_are_unknown() {
    let mut bare = node(42);
    let fields = bare.as_object_mut().expect("object");
    for name in [
        "isDraft",
        "headRefOid",
        "reviewDecision",
        "mergeable",
        "mergeStateStatus",
        "statusCheckRollup",
        "reviewThreads",
        "viewerLatestReview",
        "reviewRequests",
        "latestOpinionatedReviews",
        "updatedAt",
        "mergedAt",
    ] {
        fields.remove(name);
    }

    let pull_request = read_from(REVIEWED, bare);

    assert_eq!(pull_request.approval, Approval::default());
    assert_eq!(pull_request.draft, None);
    assert_eq!(pull_request.head_commit, None);
    assert_eq!(pull_request.changes_requested, None);
    assert_eq!(pull_request.own_review, None);
    assert_eq!(pull_request.pipeline, None);
    assert_eq!(pull_request.merge_status, None);
    assert_eq!(pull_request.conflicts, None);
    assert_eq!(pull_request.open_discussions, None);
    assert_eq!(pull_request.updated_at, None);
}

#[test]
fn fields_that_an_older_server_does_not_have_are_left_out() {
    let field = "viewerLatestReview";
    let error = json!({
        "message": format!("Field '{field}' doesn't exist on type 'PullRequest'"),
        "extensions": { "code": "undefinedField", "typeName": "PullRequest", "fieldName": field },
    });
    let rejected = json!({ "errors": [error] }).to_string();
    let gh = gh([failure(&rejected, "gh: Field"), answer(data(&[]))]);

    assert!(gh.read().expect("read").is_complete());

    assert!(gh.calls()[0][5].contains(field));
    assert!(!gh.calls()[1][5].contains(field));
}

#[test]
fn second_page_is_asked_for_only_where_there_is_one() {
    let mut first_page = page([node(1)]);
    first_page["issueCount"] = json!(2);
    first_page["pageInfo"] = json!({ "hasNextPage": true, "endCursor": "c1" });
    let mut last_page = page([node(2)]);
    last_page["issueCount"] = json!(2);
    let gh = gh([
        answer(data(&[(REVIEWED, first_page)])),
        answer(json!({ "data": { "viewer": { "login": "me" }, REVIEWED: last_page } })),
    ]);

    let found = gh.read().expect("read");

    assert!(found.is_complete(), "{:?}", found.incomplete);
    let numbers: Vec<u64> = found.merge_requests.iter().map(|mr| mr.number).collect();
    assert_eq!(numbers, [1, 2]);
    assert_eq!(
        gh.variables(1)[2..],
        [
            "withAuthored=false",
            "withAssigned=false",
            "withReview=false",
            "withReviewed=true",
            "reviewed=c1"
        ]
    );
}

/// One was merged after the first page was read, so another one moved up to that page.
#[test]
fn count_that_goes_down_between_pages_is_a_gap() {
    let mut first_page = page([node(1), node(2)]);
    first_page["issueCount"] = json!(4);
    first_page["pageInfo"] = json!({ "hasNextPage": true, "endCursor": "c1" });
    let mut last_page = page([node(4)]);
    last_page["issueCount"] = json!(3);
    let pages = [first_page, last_page].map(|page| answer(data(&[(AUTHORED, page)])));
    assert!(!gh(pages).read().expect("read").is_complete());
}

#[test]
fn error_makes_nulls_unclear_only_where_it_is() {
    let bare = |number| {
        let nulls = json!({ "statusCheckRollup": null, "reviewDecision": null });
        with(node(number), nulls)
    };
    let pipelines = |path: Value| {
        let mut body = data(&[
            (AUTHORED, page([bare(1), bare(2)])),
            (ASSIGNED, page([bare(3)])),
        ]);
        body["errors"] = json!([{ "type": "FORBIDDEN", "message": "hidden", "path": path }]);
        let found = gh([answer(body)]).read().expect("read");
        assert!(!found.is_complete());
        let pipelines = found.merge_requests.iter().map(|mr| mr.pipeline.is_some());
        pipelines.collect::<Vec<bool>>()
    };
    let in_second = json!([AUTHORED, "nodes", 1, "statusCheckRollup"]);
    assert_eq!(pipelines(in_second), [true, false, true]);
    for unclear in [Value::Null, json!([]), json!(["viewer"])] {
        assert_eq!(pipelines(unclear), [false, false, false]);
    }
    assert_eq!(pipelines(json!([ASSIGNED, "nodes"])), [true, true, false]);
}

#[test]
fn refusal_is_not_over_when_the_decision_could_not_be_read() {
    let refused = node_with(json!({
        "reviewDecision": null,
        "latestOpinionatedReviews": reviews(&[("joe", "CHANGES_REQUESTED")]),
        "reviewRequests": requests(&["joe"]),
    }));
    let mut body = data(&[(AUTHORED, page([refused]))]);
    let path = json!([AUTHORED, "nodes", 0, "reviewDecision"]);
    body["errors"] = json!([{ "message": "Timeout", "path": path }]);
    let found = gh([answer(body)]).read().expect("read");
    assert_eq!(found.merge_requests[0].changes_requested, None);
}

#[test]
fn answers_with_gaps_are_incomplete() {
    let mut fewer = page([node(1)]);
    fewer["issueCount"] = json!(2);
    for (gap, search) in [
        ("fewer than counted", fewer),
        ("hidden pull request", page([Value::Null, node(1)])),
        (
            "no repo",
            page([with(node(1), json!({ "baseRepository": null }))]),
        ),
        ("no search", Value::Null),
    ] {
        let gh = gh([answer(data(&[(AUTHORED, search)]))]);
        assert!(!gh.read().expect(gap).is_complete(), "{gap}");
    }
}

/// An organisation that wants a single sign-on, which this login has not done.
#[test]
fn errors_beside_data_make_it_incomplete() {
    let hidden = node_with(json!({
        "statusCheckRollup": null, "reviewDecision": null,
        "latestOpinionatedReviews": reviews(&[]),
    }));
    let mut body = data(&[(AUTHORED, page([Value::Null, hidden]))]);
    body["errors"] = json!([{
        "type": "FORBIDDEN",
        "message": "Resource protected by organization SAML enforcement.",
    }]);
    // `gh` fails although it prints the answer.
    let output = failure(&body.to_string(), "gh: Resource protected by organization");

    let found = gh([output]).read().expect("some data");

    let reason = found.incomplete.expect("incomplete");
    assert!(reason.contains("SAML enforcement"), "{reason}");
    let pull_request = &found.merge_requests[0];
    assert_eq!(pull_request.pipeline, None, "perhaps it failed");
    assert_eq!(pull_request.approval.approved, None, "perhaps it failed");
}

#[test]
fn pull_request_that_the_search_wrongly_calls_open_is_left_out() {
    let states = ["MERGED", "CLOSED", "OPEN"];
    let nodes = (1..)
        .zip(states)
        .map(|(number, state)| with(node(number), json!({ "state": state })));
    let found = gh([answer(data(&[(AUTHORED, page(nodes))]))])
        .read()
        .expect("read");
    assert!(found.is_complete());
    let numbers: Vec<u64> = found.merge_requests.iter().map(|mr| mr.number).collect();
    assert_eq!(numbers, [3]);
}

#[test]
fn kinds_of_failure_are_told_apart() {
    let limit = "API rate limit already exceeded for user ID 1.";
    let limited = |kind: &str, data: Value| {
        let errors = json!([{ "type": kind, "message": limit }]);
        json!({ "data": data, "errors": errors }).to_string()
    };
    let part = json!({ "viewer": { "login": "me" }, "repository": null, AUTHORED: null });
    for (stdout, stderr, expected) in [
        (
            "",
            "To get started with GitHub CLI, please run:  gh auth login",
            "no login",
        ),
        ("", "gh: Bad credentials (HTTP 401)", "no login"),
        (
            r#"{"message":"Bad credentials"}"#,
            "gh: Bad credentials",
            "no login",
        ),
        ("", "error connecting to github.com", "unreachable"),
        (
            "",
            "dial tcp: lookup github.com: no such host",
            "unreachable",
        ),
        (
            "",
            "gh: API rate limit exceeded for user ID 1. (HTTP 403)",
            "rate limited",
        ),
        ("", "gh: API rate limit exceeded (HTTP 429)", "rate limited"),
        (
            "",
            "gh: You have exceeded a secondary rate limit. (HTTP 403)",
            "rate limited",
        ),
        (
            &limited("RATE_LIMITED", Value::Null),
            "gh: limit",
            "rate limited",
        ),
        (
            &limited("RATE_LIMIT", part.clone()),
            "gh: limit",
            "rate limited",
        ),
        (&limited("", Value::Null), "gh: limit", "rate limited"),
        ("", "gh: HTTP 502", "failed"),
        ("", "gh: Not Found (HTTP 404)", "failed"),
        ("{}", "", "failed"),
    ] {
        let error = gh([failure(stdout, stderr)]).read().expect_err(expected);
        assert_eq!(kind(&error), expected, "{stdout} {stderr}");
        let error = gh([failure(stdout, stderr)]).outcome().expect_err(expected);
        assert_eq!(kind(&error), expected, "outcome: {stdout} {stderr}");
    }
    let missing = gh([Err(std::io::ErrorKind::NotFound.into())]).read();
    assert_eq!(missing, Err(RemoteError::CliMissing { cli: "gh".into() }));
}

#[test]
fn answer_without_a_viewer_is_an_error() {
    for body in [
        json!({ "data": {} }),
        json!({ "data": { "viewer": null }, "errors": [{ "message": "Timeout" }] }),
    ] {
        let error = gh([answer(body)]).read().expect_err("nobody");
        assert_eq!(kind(&error), "failed");
    }
}

fn outcome_of(repository: Value, errors: Value) -> Output {
    let data = json!({ "viewer": { "login": "me" }, "repository": repository });
    answer(json!({ "data": data, "errors": errors }))
}

#[test]
fn outcome_of_a_pull_request() {
    let time = "2026-01-02T03:04:05Z";
    let read = |state: &str, merged: Value, closed: Value| {
        let pull_request = json!({
            "state": state, "mergedAt": merged, "closedAt": closed, "updatedAt": time,
        });
        let gh = gh([outcome_of(
            json!({ "pullRequest": pull_request }),
            json!([]),
        )]);
        let outcome = gh.outcome().expect("outcome");
        assert_eq!(
            gh.variables(0),
            ["owner=acme", "name=platform", "number=42"]
        );
        assert_eq!(outcome.updated_at, Some(UPDATED_AT));
        (outcome.state, outcome.merged_at, outcome.closed_at)
    };
    assert_eq!(
        read("MERGED", json!(time), json!(time)),
        (MergeRequestState::Merged, Some(UPDATED_AT), None)
    );
    assert_eq!(
        read("CLOSED", Value::Null, json!(time)),
        (MergeRequestState::Closed, None, Some(UPDATED_AT))
    );
    assert_eq!(
        read("OPEN", Value::Null, Value::Null),
        (MergeRequestState::Open, None, None)
    );
}

#[test]
fn only_a_confirmed_absence_is_not_found() {
    let error = |kind: &str| json!({ "type": kind, "message": "Could not resolve" });
    for repository in [Value::Null, json!({ "pullRequest": null })] {
        let gone = gh([outcome_of(repository.clone(), json!([error("NOT_FOUND")]))]);
        let not_found = RemoteError::NotFound("acme/platform#42".into());
        assert_eq!(gone.outcome(), Err(not_found));
        for errors in [
            json!([]),
            json!([error("FORBIDDEN")]),
            json!([error("NOT_FOUND"), error("FORBIDDEN")]),
            json!([{ "message": "Timeout" }]),
        ] {
            let unclear = gh([outcome_of(repository.clone(), errors)]).outcome();
            assert_eq!(kind(&unclear.expect_err("not clear")), "failed");
        }
    }
}
