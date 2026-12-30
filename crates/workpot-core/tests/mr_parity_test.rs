//! The same situation on GitLab and on GitHub gives the same facts and the same status. All data is
//! invented.

#![allow(clippy::disallowed_methods)]

mod mr_hosts;

use mr_hosts::github::{requests, reviews, threads};
use mr_hosts::{Cli, answer, github, gitlab, with};
use serde_json::{Value, json};
use workpot_core::domain::merge_request::{
    MergeRequestInfo, MergeStatus, PipelineState, ReviewState, Roles,
};
use workpot_core::services::mr_status::MrStatus;

/// What GitHub cannot say, applied to what GitLab says.
type LessOnGithub = fn(&mut MergeRequestInfo);

struct Situation {
    name: &'static str,
    gitlab: Value,
    github: Value,
    /// Search of GitHub that finds it. GitLab keeps a reviewer who has reviewed in one list.
    github_search: &'static str,
    less_on_github: LessOnGithub,
    /// Checks that the situation is the one in the name.
    holds: fn(&MergeRequestInfo) -> bool,
}

fn read_gitlab(changes: Value) -> MergeRequestInfo {
    let node = with(gitlab::node(42), changes);
    let page = gitlab::page([node]);
    let answers = [answer(gitlab::data(&[(gitlab::REVIEW, page)]))];
    only_one(Cli::new(gitlab::host(), answers))
}

fn read_github(search: &str, changes: Value) -> MergeRequestInfo {
    let node = with(github::node(42), changes);
    let answers = [answer(github::data(&[(search, github::page([node]))]))];
    only_one(Cli::new(github::host(), answers))
}

fn only_one(cli: Cli) -> MergeRequestInfo {
    let found = cli.read().expect("read");
    assert_eq!(found.incomplete, None);
    let [merge_request] = found.merge_requests.try_into().expect("one");
    merge_request
}

/// GitHub never says how many approvals are needed or left.
fn no_numbers(merge_request: &mut MergeRequestInfo) {
    merge_request.approval.required = None;
    merge_request.approval.left = None;
}

/// GitHub gives no reason for a merge that is blocked, unless it is the review.
fn no_reason(merge_request: &mut MergeRequestInfo) {
    no_numbers(merge_request);
    merge_request.merge_status = Some(MergeStatus::Other("BLOCKED".into()));
}

fn gitlab_reviewers(states: &[(&str, &str)]) -> Value {
    let nodes: Vec<Value> = states
        .iter()
        .map(|(who, state)| {
            json!({ "username": who, "mergeRequestInteraction": { "reviewState": state } })
        })
        .collect();
    json!({ "nodes": nodes })
}

/// Joe has approved and that is enough.
fn approved(gitlab: Value, github: Value) -> (Value, Value) {
    let gitlab_base = json!({
        "approved": true, "approvalsRequired": 1, "approvalsLeft": 0,
        "detailedMergeStatus": "MERGEABLE",
    });
    let github_base = json!({ "reviewDecision": "APPROVED", "mergeStateStatus": "CLEAN" });
    (with(gitlab_base, gitlab), with(github_base, github))
}

fn situation(
    name: &'static str,
    (gitlab, github): (Value, Value),
    less_on_github: LessOnGithub,
    holds: fn(&MergeRequestInfo) -> bool,
) -> Situation {
    Situation {
        name,
        gitlab,
        github,
        github_search: github::REQUESTED,
        less_on_github,
        holds,
    }
}

fn situations() -> Vec<Situation> {
    vec![
        situation(
            "draft",
            (
                json!({ "draft": true, "detailedMergeStatus": "DRAFT_STATUS" }),
                json!({ "isDraft": true, "mergeStateStatus": "BLOCKED" }),
            ),
            no_numbers,
            |mr| mr.draft == Some(true) && mr.merge_status == Some(MergeStatus::Draft),
        ),
        situation(
            "own review missing",
            (json!({}), json!({})),
            no_numbers,
            |mr| mr.own_review == Some(ReviewState::Unreviewed),
        ),
        situation(
            "approved and ready to merge",
            approved(json!({}), json!({})),
            no_numbers,
            |mr| {
                mr.approval.is_given() == Some(true)
                    && mr.merge_status == Some(MergeStatus::Mergeable)
            },
        ),
        situation(
            "ready to merge without an approval, because none is needed",
            approved(
                json!({ "approvalsRequired": 0, "approvedBy": { "nodes": [] } }),
                json!({ "reviewDecision": null, "latestOpinionatedReviews": reviews(&[]) }),
            ),
            |_| {},
            |mr| mr.approval.approved == Some(true) && mr.approval.is_given() == Some(false),
        ),
        situation(
            "changes requested",
            (
                json!({
                    "approvedBy": { "nodes": [] },
                    "reviewers": gitlab_reviewers(
                        &[("joe", "REQUESTED_CHANGES"), ("me", "UNREVIEWED")],
                    ),
                    "detailedMergeStatus": "REQUESTED_CHANGES",
                }),
                json!({
                    "reviewDecision": "CHANGES_REQUESTED",
                    "latestOpinionatedReviews": reviews(&[("joe", "CHANGES_REQUESTED")]),
                }),
            ),
            no_numbers,
            |mr| mr.changes_requested == Some(true) && mr.approval.is_given() == Some(false),
        ),
        // The pipeline is there as a fact on both, only not as the reason.
        situation(
            "failed pipeline that has to succeed",
            approved(
                json!({
                    "headPipeline": { "status": "FAILED" }, "detailedMergeStatus": "CI_MUST_PASS",
                }),
                json!({
                    "statusCheckRollup": { "state": "FAILURE" }, "mergeStateStatus": "BLOCKED",
                }),
            ),
            no_reason,
            |mr| mr.pipeline == Some(PipelineState::Failed),
        ),
        situation(
            "failed pipeline that does not matter",
            approved(
                json!({ "headPipeline": { "status": "FAILED" } }),
                json!({
                    "statusCheckRollup": { "state": "FAILURE" }, "mergeStateStatus": "UNSTABLE",
                }),
            ),
            no_numbers,
            |mr| mr.merge_status == Some(MergeStatus::Mergeable),
        ),
        situation(
            "running pipeline",
            approved(
                json!({
                    "headPipeline": { "status": "RUNNING" },
                    "detailedMergeStatus": "CI_STILL_RUNNING",
                }),
                json!({
                    "statusCheckRollup": { "state": "PENDING" }, "mergeStateStatus": "BLOCKED",
                }),
            ),
            no_reason,
            |mr| mr.pipeline == Some(PipelineState::InProgress),
        ),
        situation(
            "no pipeline",
            approved(
                json!({ "headPipeline": null }),
                json!({ "statusCheckRollup": null }),
            ),
            no_numbers,
            |mr| mr.pipeline == Some(PipelineState::Absent),
        ),
        situation(
            "open discussions block the merge",
            approved(
                json!({ "detailedMergeStatus": "DISCUSSIONS_NOT_RESOLVED" }),
                json!({ "mergeStateStatus": "BLOCKED", "reviewThreads": threads(&[true, false]) }),
            ),
            no_reason,
            |mr| mr.open_discussions == Some(true),
        ),
        situation(
            "conflict",
            approved(
                json!({ "conflicts": true, "detailedMergeStatus": "CONFLICT" }),
                json!({ "mergeable": "CONFLICTING", "mergeStateStatus": "DIRTY" }),
            ),
            no_numbers,
            |mr| mr.conflicts == Some(true) && mr.merge_status == Some(MergeStatus::Conflicts),
        ),
        situation(
            "conflicts not checked yet",
            approved(
                json!({ "detailedMergeStatus": "UNCHECKED" }),
                json!({ "mergeable": "UNKNOWN", "mergeStateStatus": "UNKNOWN" }),
            ),
            no_numbers,
            |mr| mr.conflicts.is_none() && mr.merge_status == Some(MergeStatus::Checking),
        ),
        Situation {
            github_search: github::REVIEWED,
            ..situation(
                "own review given, but not merged",
                approved(
                    json!({
                        "approvedBy": { "nodes": [{ "username": "me" }] },
                        "reviewers": gitlab_reviewers(&[("me", "APPROVED")]),
                    }),
                    json!({
                        "latestOpinionatedReviews": reviews(&[("me", "APPROVED")]),
                        "viewerLatestReview": { "state": "APPROVED" },
                        "reviewRequests": requests(&[]),
                    }),
                ),
                no_numbers,
                |mr| mr.own_review == Some(ReviewState::Approved) && mr.roles.reviewer,
            )
        },
        Situation {
            github_search: github::REVIEWED,
            ..situation(
                "only commented",
                (
                    json!({ "reviewers": gitlab_reviewers(&[("me", "REVIEWED")]) }),
                    json!({
                        "viewerLatestReview": { "state": "COMMENTED" },
                        "reviewRequests": requests(&[]),
                    }),
                ),
                no_numbers,
                |mr| mr.own_review == Some(ReviewState::Reviewed) && mr.roles.reviewer,
            )
        },
        situation(
            "dependency bot",
            (
                json!({ "author": { "username": "renovate", "bot": true } }),
                json!({ "author": { "__typename": "Bot", "login": "renovate" } }),
            ),
            no_numbers,
            MergeRequestInfo::is_from_dependency_bot,
        ),
    ]
}

#[test]
fn same_situation_gives_the_same_facts_and_status_on_both_hosts() {
    for situation in situations() {
        let name = situation.name;
        let mut gitlab = read_gitlab(situation.gitlab);
        let mut github = read_github(situation.github_search, situation.github);
        assert!((situation.holds)(&gitlab), "GitLab, {name}: {gitlab:#?}");
        assert!((situation.holds)(&github), "GitHub, {name}: {github:#?}");

        for roles in [Roles::AUTHOR, Roles::ASSIGNEE, gitlab.roles] {
            (gitlab.roles, github.roles) = (roles, roles);
            let status = MrStatus::of(&gitlab);
            assert_eq!(status, MrStatus::of(&github), "{name}, {roles:?}");
        }

        (situation.less_on_github)(&mut gitlab);
        if gitlab.open_discussions.is_none() {
            // GitLab only says so when they are the reason.
            github.open_discussions = None;
        }
        gitlab.host = github.host.clone();
        gitlab.web_url = github.web_url.clone();
        gitlab.pipeline_url = github.pipeline_url.clone();
        gitlab.target_project = github.target_project.clone();
        gitlab.source_project = github.source_project.clone();
        assert_eq!(gitlab, github, "{name}");
    }
}
