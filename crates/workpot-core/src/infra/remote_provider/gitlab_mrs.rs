//! Merge requests from the GraphQL API of GitLab.

use super::RemoteError;
use super::graphql::{Answer, Variable};
use crate::domain::config::RemoteHost;
use crate::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestOutcome, MergeRequestState, MergeStatus,
    OpenMergeRequests, PipelineState, ProjectRef, ReviewState, Roles,
};
use serde_json::Value;
use std::collections::BTreeMap;

/// GitLab limits the complexity of a query, and it grows with this. The one below costs about 240
/// of the 250 that a normal user has by default.
const PAGE_SIZE: u32 = 50;

/// Limits what one poll reads. Beyond it, the answer is marked as incomplete.
const MAX_PAGES: usize = 10;

/// Approvers and reviewers that are read of one merge request.
const MAX_PEOPLE: u32 = 20;

/// Every field in [`OPTIONAL_FIELDS`] has a line of its own, see [`without_fields`].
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

/// Fields that not every version and edition of GitLab has. It rejects the whole query for one
/// that it does not know, so the query is repeated without it.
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

/// Sends a query with its variables to the host.
pub(super) type Ask<'a> = &'a dyn Fn(&str, &[Variable<'_>]) -> Result<Answer, RemoteError>;

/// One of the lists of the query, each with pages of its own.
struct List {
    field: &'static str,
    include_variable: &'static str,
    cursor_variable: &'static str,
    roles: Roles,
    cursor: Option<String>,
    has_more: bool,
}

fn lists() -> [List; 3] {
    let list = |field, include_variable, cursor_variable, roles| List {
        field,
        include_variable,
        cursor_variable,
        roles,
        cursor: None,
        has_more: true,
    };
    let none = Roles::default();
    [
        list(
            "authoredMergeRequests",
            "withAuthored",
            "authored",
            Roles {
                author: true,
                ..none
            },
        ),
        list(
            "assignedMergeRequests",
            "withAssigned",
            "assigned",
            Roles {
                assignee: true,
                ..none
            },
        ),
        list(
            "reviewRequestedMergeRequests",
            "withReview",
            "review",
            Roles {
                reviewer: true,
                ..none
            },
        ),
    ]
}

/// What has been read so far.
#[derive(Default)]
struct Found {
    by_project_and_number: BTreeMap<(String, u64), MergeRequestInfo>,
    incomplete: Option<String>,
}

impl Found {
    fn add(&mut self, merge_request: MergeRequestInfo) {
        let project = merge_request.target_project.path.clone();
        self.by_project_and_number
            .entry((project, merge_request.number))
            .and_modify(|known| known.roles = known.roles.and(merge_request.roles))
            .or_insert(merge_request);
    }

    /// The first reason is kept.
    fn is_missing(&mut self, reason: impl Into<String>) {
        self.incomplete.get_or_insert_with(|| reason.into());
    }
}

pub(super) fn open_merge_requests(
    host: &RemoteHost,
    ask: Ask<'_>,
) -> Result<OpenMergeRequests, RemoteError> {
    let mut lists = lists();
    let mut found = Found::default();
    let mut omitted = Vec::new();
    let mut user = String::new();
    for _ in 0..MAX_PAGES {
        let answer = ask_for_page(ask, &lists, &mut omitted)?;
        user = logged_in_user(host, &answer)?;
        read_page(host, &user, &answer, &mut lists, &mut found);
        if lists.iter().all(|list| !list.has_more) {
            break;
        }
    }
    if lists.iter().any(|list| list.has_more) {
        let most = MAX_PAGES * PAGE_SIZE as usize;
        found.is_missing(format!("a list has more than {most} merge requests"));
    }
    Ok(OpenMergeRequests {
        user,
        merge_requests: found.by_project_and_number.into_values().collect(),
        incomplete: found.incomplete,
    })
}

/// Add what `answer` has of every list that was asked for.
fn read_page(
    host: &RemoteHost,
    user: &str,
    answer: &Answer,
    lists: &mut [List],
    found: &mut Found,
) {
    let is_partial = !answer.errors.is_empty();
    if is_partial {
        let errors = answer.errors.join("; ");
        found.is_missing(format!("the host reported errors: {errors}"));
    }
    for list in lists.iter_mut().filter(|list| list.has_more) {
        let page = &answer.data["currentUser"][list.field];
        let reader = Reader {
            host,
            user,
            roles: list.roles,
            is_partial,
        };
        reader.read_nodes(page, found);
        list.go_to_next_page(page, found);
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
        return Err(RemoteError::Failed(answer.errors.join("; ")));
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

/// Ask for the next page of every list that has one. Adds fields that the host does not know to
/// `omitted`, for the pages to come.
fn ask_for_page(
    ask: Ask<'_>,
    lists: &[List],
    omitted: &mut Vec<String>,
) -> Result<Answer, RemoteError> {
    let mut variables = vec![
        Variable::Number("first", PAGE_SIZE),
        Variable::Number("people", MAX_PEOPLE),
    ];
    for list in lists {
        variables.push(Variable::Flag(list.include_variable, list.has_more));
        if let Some(cursor) = &list.cursor {
            variables.push(Variable::Text(list.cursor_variable, cursor));
        }
    }
    loop {
        let answer = ask(&without_fields(OPEN_QUERY, omitted), &variables)?;
        if answer.unknown_fields.is_empty() {
            return Ok(answer);
        }
        let known = omitted.len();
        for field in answer.unknown_fields {
            if OPTIONAL_FIELDS.contains(&field.as_str()) && !omitted.contains(&field) {
                omitted.push(field);
            }
        }
        if omitted.len() == known {
            return Err(RemoteError::Failed(answer.errors.join("; ")));
        }
        log::debug!("GitLab does not know the fields {omitted:?}");
    }
}

/// `query` without the lines that have one of `fields`.
fn without_fields(query: &str, fields: &[String]) -> String {
    let has_field = |line: &str| {
        line.split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| fields.iter().any(|field| field == word))
    };
    let lines: Vec<&str> = query.lines().filter(|line| !has_field(line)).collect();
    lines.join("\n")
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
        _ => Err(RemoteError::Failed(answer.errors.join("; "))),
    }
}

impl List {
    fn go_to_next_page(&mut self, page: &Value, found: &mut Found) {
        let info = &page["pageInfo"];
        let next = text(info, "endCursor");
        match info["hasNextPage"].as_bool() {
            Some(true) if next.is_some() && next != self.cursor => self.cursor = next,
            Some(false) => self.has_more = false,
            _ => {
                self.has_more = false;
                found.is_missing(format!("{} has no usable next page", self.field));
            }
        }
    }
}

/// Reads the merge requests of one list.
struct Reader<'a> {
    host: &'a RemoteHost,
    user: &'a str,
    roles: Roles,
    /// The host reported errors, so a null can mean that a value could not be read.
    is_partial: bool,
}

impl Reader<'_> {
    fn read_nodes(&self, page: &Value, found: &mut Found) {
        let Some(nodes) = page["nodes"].as_array() else {
            found.is_missing("a list of merge requests is missing");
            return;
        };
        for node in nodes {
            match self.read(node) {
                Some(merge_request) => found.add(merge_request),
                None => found.is_missing("a merge request could not be read"),
            }
        }
    }

    /// `None` when something is missing that every merge request has.
    fn read(&self, node: &Value) -> Option<MergeRequestInfo> {
        let merge_status = text(node, "detailedMergeStatus").map(|raw| merge_status(&raw));
        Some(MergeRequestInfo {
            host: self.host.clone(),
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
            roles: self.roles,
            approval: approval(node),
            changes_requested: changes_requested(node, merge_status.as_ref()),
            own_review: self.own_review(node),
            pipeline: self.pipeline(node),
            conflicts: conflicts(node, merge_status.as_ref()),
            merge_status,
            updated_at: time(node, "updatedAt"),
            merged_at: time(node, "mergedAt"),
        })
    }

    fn own_review(&self, node: &Value) -> Option<ReviewState> {
        let me = reviewers(node)?
            .iter()
            .find(|reviewer| reviewer["username"].as_str() == Some(self.user))?;
        review_state(me)
    }

    fn pipeline(&self, node: &Value) -> Option<PipelineState> {
        match node.get("headPipeline")? {
            Value::Null if self.is_partial => None,
            Value::Null => Some(PipelineState::Absent),
            pipeline => text(pipeline, "status").map(|raw| pipeline_state(&raw)),
        }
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
        // Locked for the moment in which GitLab merges it.
        "opened" | "locked" => MergeRequestState::Open,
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

fn text(node: &Value, key: &str) -> Option<String> {
    super::str_field(node, key)
}

fn time(node: &Value, key: &str) -> Option<i64> {
    let raw = text(node, key)?;
    match raw.parse::<jiff::Timestamp>() {
        Ok(time) => Some(time.as_second()),
        Err(e) => {
            log::warn!("GitLab sent a time for {key} that cannot be read: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_optional_field_can_be_left_out_alone() {
        let words = |query: &str| -> Vec<String> {
            query
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|word| !word.is_empty())
                .map(str::to_string)
                .collect()
        };
        for field in OPTIONAL_FIELDS {
            let query = without_fields(OPEN_QUERY, &[field.to_string()]);
            let left_out = words(OPEN_QUERY).len() - words(&query).len();
            let expected = match field {
                "headPipeline" | "mergeRequestInteraction" | "reviewState" => 2,
                _ => 1,
            };
            assert_eq!(left_out, expected, "{field}");
            let count = |c| query.matches(c).count();
            assert_eq!(count('{'), count('}'), "{field}");
        }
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
