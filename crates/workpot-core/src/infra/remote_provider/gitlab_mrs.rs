//! Merge requests from the GraphQL API of GitLab.

use super::graphql::{Answer, Variable};
use super::mr_lists::{Ask, Context, Dialect, ListQuery, ListSpec, MAX_PEOPLE, text, time};
use super::{RemoteError, mr_lists};
use crate::domain::config::RemoteHost;
use crate::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestOutcome, MergeRequestState, MergeStatus,
    OpenMergeRequests, PipelineState, ProjectRef, ReviewState, Roles,
};
use serde_json::Value;

/// GitLab limits the complexity of a query. This one costs about 240 of the 250 that a normal user
/// has by default, with the page size of [`mr_lists`].
const OPEN_QUERY: &str = "\
query($first: Int!, $people: Int!, $withAuthored: Boolean!, $withAssigned: Boolean!, $withReview: Boolean!, $authored: String, $assigned: String, $review: String) {
  currentUser {
    username
    authoredMergeRequests(state: opened, first: $first, after: $authored) @include(if: $withAuthored) { ...page }
    assignedMergeRequests(state: opened, first: $first, after: $assigned) @include(if: $withAssigned) { ...page }
    reviewRequestedMergeRequests(state: opened, first: $first, after: $review) @include(if: $withReview) { ...page }
  }
}
fragment page on MergeRequestConnection {
  pageInfo { hasNextPage endCursor }
  nodes { ...mr }
}
fragment mr on MergeRequest {
  iid title webUrl state sourceBranch updatedAt mergedAt
  draft
  diffHeadSha
  approved
  approvalsRequired
  approvalsLeft
  approvedBy(first: $people) { nodes { username } }
  detailedMergeStatus
  conflicts
  headPipeline { status }
  sourceProject { fullPath webUrl }
  targetProject { fullPath webUrl }
  author {
    username
    bot
  }
  reviewers(first: $people) {
    nodes {
      username
      mergeRequestInteraction { reviewState }
    }
  }
}";

const OPTIONAL_FIELDS: [&str; 11] = [
    "draft",
    "diffHeadSha",
    "approved",
    "approvalsRequired",
    "approvalsLeft",
    "detailedMergeStatus",
    "conflicts",
    "headPipeline",
    "bot",
    "mergeRequestInteraction",
    "reviewState",
];

const OUTCOME_QUERY: &str = "\
query($project: ID!, $number: String!) {
  currentUser { username }
  project(fullPath: $project) {
    mergeRequest(iid: $number) { iid state mergedAt closedAt updatedAt }
  }
}";

static LIST_QUERY: ListQuery = ListQuery {
    text: OPEN_QUERY,
    optional_fields: &OPTIONAL_FIELDS,
    lists: &[
        ListSpec {
            field: "authoredMergeRequests",
            include_variable: "withAuthored",
            cursor_variable: "authored",
            roles: Roles::AUTHOR,
        },
        ListSpec {
            field: "assignedMergeRequests",
            include_variable: "withAssigned",
            cursor_variable: "assigned",
            roles: Roles::ASSIGNEE,
        },
        ListSpec {
            field: "reviewRequestedMergeRequests",
            include_variable: "withReview",
            cursor_variable: "review",
            roles: Roles::REVIEWER,
        },
    ],
};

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
        &LIST_QUERY
    }

    fn logged_in_user(&self, answer: &Answer) -> Result<String, RemoteError> {
        logged_in_user(self.host, answer)
    }

    fn lists<'a>(&self, data: &'a Value) -> &'a Value {
        &data["currentUser"]
    }

    fn read(&self, node: &Value, context: &Context<'_>) -> Option<MergeRequestInfo> {
        let merge_status = text(node, "detailedMergeStatus").map(|raw| merge_status(&raw));
        Some(MergeRequestInfo {
            host: context.host.clone(),
            target_project: project(&node["targetProject"])?,
            number: number(&node["iid"])?,
            title: text(node, "title")?,
            web_url: text(node, "webUrl")?,
            state: merge_request_state(&text(node, "state")?),
            draft: node["draft"].as_bool(),
            source_branch: text(node, "sourceBranch")?,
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
            conflicts: conflicts(node, merge_status.as_ref()),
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
            &LIST_QUERY,
            &[
                ("headPipeline", 2),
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
