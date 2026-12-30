//! Merge requests from the GraphQL API of GitLab.

use super::graphql::{Answer, Variable};
use super::mr_lists::{Ask, Context, Dialect, ListQuery, MAX_PEOPLE, text, time};
use super::{RemoteError, mr_lists, mr_queries};
use crate::domain::config::RemoteHost;
use crate::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestOutcome, MergeRequestState, MergeStatus,
    OpenMergeRequests, PipelineState, ProjectRef, ReviewState,
};
use serde_json::Value;

const OUTCOME_QUERY: &str = include_str!("gitlab_outcome.graphql");

struct GitLab<'a> {
    host: &'a RemoteHost,
}

pub(super) fn open_merge_requests(
    host: &RemoteHost,
    ask: Ask<'_>,
) -> Result<OpenMergeRequests, RemoteError> {
    mr_lists::open_merge_requests(&GitLab { host }, host, ask)
}

impl Dialect for GitLab<'_> {
    fn query(&self) -> &'static ListQuery {
        &mr_queries::GITLAB
    }

    fn logged_in_user(&self, answer: &Answer) -> Result<String, RemoteError> {
        logged_in_user(self.host, answer)
    }

    fn lists<'a>(&self, data: &'a Value) -> &'a Value {
        &data["currentUser"]
    }

    fn read(&self, node: &Value, context: &Context<'_>) -> Option<MergeRequestInfo> {
        let merge_status = text(node, "detailedMergeStatus").map(|raw| merge_status(&raw));
        let web_url = text(node, "webUrl")?;
        Some(MergeRequestInfo {
            host: context.host.clone(),
            target_project: ProjectRef {
                path: text(&node["targetProject"], "fullPath")?,
                web_url: project_url(&web_url),
            },
            number: number(&node["iid"])?,
            title: text(node, "title")?,
            state: merge_request_state(&text(node, "state")?),
            draft: node["draft"].as_bool(),
            source_branch: text(node, "sourceBranch")?,
            target_branch: text(node, "targetBranch"),
            source_project: project(&node["sourceProject"]),
            head_commit: text(node, "diffHeadSha"),
            author: text(&node["author"], "username").map(|username| Author {
                username,
                bot: node["author"]["bot"].as_bool(),
            }),
            roles: context.list.roles,
            approval: approval(node),
            changes_requested: changes_requested(node, merge_status.as_ref()),
            own_review: own_review(node, context.user),
            pipeline: pipeline(node, context.is_partial),
            pipeline_url: pipeline_url(node, &web_url),
            web_url,
            conflicts: conflicts(node, merge_status.as_ref()),
            open_discussions: (merge_status == Some(MergeStatus::OpenDiscussions)).then_some(true),
            merge_status,
            updated_at: time(node, "updatedAt"),
            merged_at: time(node, "mergedAt"),
        })
    }
}

pub(super) fn merge_request_outcome(
    host: &RemoteHost,
    project: &str,
    number: u64,
    ask: Ask<'_>,
) -> Result<MergeRequestOutcome, RemoteError> {
    let number = number.to_string();
    let answer = ask(
        OUTCOME_QUERY,
        &[
            Variable::Text("project", project),
            Variable::Text("number", &number),
        ],
    )?;
    if !answer.errors.is_empty() {
        return Err(RemoteError::Failed(answer.reason()));
    }
    // Without a login, GitLab hides private projects in the same way as deleted ones.
    logged_in_user(host, &answer)?;
    let unexpected = |what: &str| {
        RemoteError::Failed(format!(
            "unexpected GitLab payload: {what} for {project}!{number}"
        ))
    };
    let gone = || RemoteError::NotFound(format!("{project}!{number}"));
    let project = match answer.data.get("project") {
        Some(Value::Null) => return Err(gone()),
        Some(project) => project,
        None => return Err(unexpected("no project")),
    };
    let merge_request = match project.get("mergeRequest") {
        Some(Value::Null) => return Err(gone()),
        Some(merge_request) => merge_request,
        None => return Err(unexpected("no merge request")),
    };
    let state = text(merge_request, "state").ok_or_else(|| unexpected("no state"))?;
    Ok(MergeRequestOutcome {
        state: merge_request_state(&state),
        merged_at: time(merge_request, "mergedAt"),
        closed_at: time(merge_request, "closedAt"),
        updated_at: time(merge_request, "updatedAt"),
    })
}

/// `glab` also asks without a login. GitLab then answers that there is no current user.
fn logged_in_user(host: &RemoteHost, answer: &Answer) -> Result<String, RemoteError> {
    match answer.data.get("currentUser") {
        Some(Value::Null) if answer.errors.is_empty() => Err(RemoteError::NotAuthenticated {
            cli: "glab".into(),
            host: host.host.clone(),
        }),
        Some(user) if user.is_object() => text(user, "username").ok_or_else(|| {
            RemoteError::Failed("unexpected GitLab payload: user without username".into())
        }),
        _ if answer.errors.is_empty() => Err(RemoteError::Failed(
            "unexpected GitLab payload: no current user".into(),
        )),
        _ => Err(RemoteError::Failed(answer.reason())),
    }
}

fn own_review(node: &Value, user: &str) -> Option<ReviewState> {
    let me = reviewers(node)?
        .iter()
        .find(|reviewer| reviewer["username"].as_str() == Some(user))?;
    review_state(me)
}

fn pipeline(node: &Value, is_partial: bool) -> Option<PipelineState> {
    match node.get("headPipeline")? {
        Value::Null if is_partial => None,
        Value::Null => Some(PipelineState::Absent),
        pipeline => text(pipeline, "status").map(|raw| pipeline_state(&raw)),
    }
}

/// GitLab gives the path on the host only.
fn pipeline_url(node: &Value, merge_request: &str) -> Option<String> {
    let path = text(&node["headPipeline"], "path")?;
    if !path.starts_with('/') {
        return None;
    }
    let (scheme, rest) = merge_request.split_once("://")?;
    let (host, _) = rest.split_once('/')?;
    Some(format!("{scheme}://{host}{path}"))
}

fn approval(node: &Value) -> Approval {
    let count = |key: &str| node[key].as_u64().and_then(|n| u32::try_from(n).ok());
    let approvers = node["approvedBy"]["nodes"].as_array();
    Approval {
        approved: node["approved"].as_bool(),
        required: count("approvalsRequired"),
        left: count("approvalsLeft"),
        approved_by: approvers
            .and_then(|people| people.iter().map(|who| text(who, "username")).collect()),
    }
}

fn reviewers(node: &Value) -> Option<&Vec<Value>> {
    node["reviewers"]["nodes"].as_array()
}

fn review_state(reviewer: &Value) -> Option<ReviewState> {
    let raw = text(&reviewer["mergeRequestInteraction"], "reviewState")?;
    Some(match raw.as_str() {
        "UNREVIEWED" => ReviewState::Unreviewed,
        "REVIEW_STARTED" => ReviewState::Started,
        "REVIEWED" => ReviewState::Reviewed,
        "REQUESTED_CHANGES" => ReviewState::RequestedChanges,
        "APPROVED" => ReviewState::Approved,
        "UNAPPROVED" => ReviewState::Unapproved,
        _ => ReviewState::Other(raw),
    })
}

/// "No" only when the state of every reviewer is known.
fn changes_requested(node: &Value, status: Option<&MergeStatus>) -> Option<bool> {
    if status == Some(&MergeStatus::ChangesRequested) {
        return Some(true);
    }
    let reviewers = reviewers(node)?;
    let states: Vec<Option<ReviewState>> = reviewers.iter().map(review_state).collect();
    if states.contains(&Some(ReviewState::RequestedChanges)) {
        return Some(true);
    }
    let has_all = reviewers.len() < MAX_PEOPLE as usize;
    let is_known =
        |state: &Option<ReviewState>| !matches!(state, None | Some(ReviewState::Other(_)));
    (has_all && states.iter().all(is_known)).then_some(false)
}

/// GitLab says "no conflicts" until it has checked the branch.
fn conflicts(node: &Value, status: Option<&MergeStatus>) -> Option<bool> {
    match (node["conflicts"].as_bool(), status) {
        (Some(true), _) | (_, Some(MergeStatus::Conflicts)) => Some(true),
        (_, None | Some(MergeStatus::Checking)) => None,
        (conflicts, _) => conflicts,
    }
}

fn merge_request_state(raw: &str) -> MergeRequestState {
    match raw.to_ascii_lowercase().as_str() {
        "opened" => MergeRequestState::Open,
        "locked" => MergeRequestState::Merging,
        "merged" => MergeRequestState::Merged,
        "closed" => MergeRequestState::Closed,
        _ => MergeRequestState::Other(raw.to_string()),
    }
}

fn pipeline_state(raw: &str) -> PipelineState {
    match raw {
        "CREATED"
        | "WAITING_FOR_RESOURCE"
        | "PREPARING"
        | "WAITING_FOR_CALLBACK"
        | "PENDING"
        | "RUNNING"
        | "SCHEDULED" => PipelineState::InProgress,
        "SUCCESS" => PipelineState::Success,
        "FAILED" => PipelineState::Failed,
        "CANCELED" | "CANCELING" => PipelineState::Canceled,
        "SKIPPED" => PipelineState::Skipped,
        "MANUAL" => PipelineState::Manual,
        _ => PipelineState::Other(raw.to_string()),
    }
}

fn merge_status(raw: &str) -> MergeStatus {
    match raw {
        "MERGEABLE" => MergeStatus::Mergeable,
        "UNCHECKED" | "CHECKING" | "PREPARING" | "APPROVALS_SYNCING" => MergeStatus::Checking,
        "DRAFT_STATUS" => MergeStatus::Draft,
        "NOT_APPROVED" => MergeStatus::NotApproved,
        "REQUESTED_CHANGES" => MergeStatus::ChangesRequested,
        "DISCUSSIONS_NOT_RESOLVED" => MergeStatus::OpenDiscussions,
        "CI_MUST_PASS" => MergeStatus::PipelineMustSucceed,
        "CI_STILL_RUNNING" => MergeStatus::PipelineRunning,
        "CONFLICT" => MergeStatus::Conflicts,
        "NEED_REBASE" => MergeStatus::NeedsRebase,
        "NOT_OPEN" => MergeStatus::NotOpen,
        _ => MergeStatus::Other(raw.to_string()),
    }
}

fn project(node: &Value) -> Option<ProjectRef> {
    Some(ProjectRef {
        path: text(node, "fullPath")?,
        web_url: text(node, "webUrl"),
    })
}

/// The project in the URL of an MR. It is not asked for, because of the limit in [`mr_queries`].
fn project_url(merge_request: &str) -> Option<String> {
    let (project, _) = merge_request.rsplit_once("/-/merge_requests/")?;
    Some(project.to_string())
}

/// GitLab sends `iid` as a string.
fn number(value: &Value) -> Option<u64> {
    match value {
        Value::String(digits) => digits.parse().ok(),
        other => other.as_u64(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_optional_field_can_be_left_out_alone() {
        mr_lists::tests::check_optional_fields(
            &mr_queries::GITLAB,
            &[
                ("headPipeline", 3),
                ("mergeRequestInteraction", 2),
                ("reviewState", 2),
            ],
        );
    }

    #[test]
    fn every_documented_pipeline_state_is_known() {
        use PipelineState::{Canceled, Failed, InProgress, Manual, Other, Skipped, Success};
        for (raw, expected) in [
            ("CREATED", InProgress),
            ("WAITING_FOR_RESOURCE", InProgress),
            ("PREPARING", InProgress),
            ("WAITING_FOR_CALLBACK", InProgress),
            ("PENDING", InProgress),
            ("RUNNING", InProgress),
            ("SCHEDULED", InProgress),
            ("SUCCESS", Success),
            ("FAILED", Failed),
            ("CANCELED", Canceled),
            ("CANCELING", Canceled),
            ("SKIPPED", Skipped),
            ("MANUAL", Manual),
            ("NEW_STATE", Other("NEW_STATE".into())),
        ] {
            assert_eq!(pipeline_state(raw), expected);
        }
    }

    #[test]
    fn merge_status_that_is_not_known_is_kept_and_not_mergeable() {
        for (raw, expected) in [
            ("MERGEABLE", MergeStatus::Mergeable),
            ("UNCHECKED", MergeStatus::Checking),
            ("CHECKING", MergeStatus::Checking),
            ("DRAFT_STATUS", MergeStatus::Draft),
            ("NOT_APPROVED", MergeStatus::NotApproved),
            ("REQUESTED_CHANGES", MergeStatus::ChangesRequested),
            ("DISCUSSIONS_NOT_RESOLVED", MergeStatus::OpenDiscussions),
            ("CI_MUST_PASS", MergeStatus::PipelineMustSucceed),
            ("CI_STILL_RUNNING", MergeStatus::PipelineRunning),
            ("CONFLICT", MergeStatus::Conflicts),
            ("NEED_REBASE", MergeStatus::NeedsRebase),
            ("NOT_OPEN", MergeStatus::NotOpen),
            (
                "SECURITY_POLICIES_VIOLATIONS",
                MergeStatus::Other("SECURITY_POLICIES_VIOLATIONS".into()),
            ),
        ] {
            assert_eq!(merge_status(raw), expected);
        }
    }
}
