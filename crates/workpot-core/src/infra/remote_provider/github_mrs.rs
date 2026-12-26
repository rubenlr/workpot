//! Pull requests from the GraphQL API of GitHub.

use super::graphql::{Answer, Variable};
use super::mr_lists::{Ask, Context, Dialect, ListQuery, ListSpec, text, time};
use super::{RemoteError, mr_lists};
use crate::domain::config::RemoteHost;
use crate::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestOutcome, MergeRequestState, MergeStatus,
    OpenMergeRequests, PipelineState, ProjectRef, ReviewState, Roles,
};
use serde_json::Value;

/// Costs 4 of the 5000 points that a user has in an hour: one for each 100 connections, and there
/// are two for each of the 50 pull requests in the four lists.
///
/// - Archived repos are left out, as on GitHub's own page. Nobody can merge or review there.
/// - `review-requested` also finds requests to a team of the user. After a review, a pull request
///   is no longer in there, so `reviewed-by` finds those that wait for something else.
/// - A team of the user can be asked to review a pull request that the user wrote.
const OPEN_QUERY: &str = "\
query($first: Int!, $people: Int!, $withAuthored: Boolean!, $withAssigned: Boolean!, $withReview: Boolean!, $withReviewed: Boolean!, $authored: String, $assigned: String, $review: String, $reviewed: String) {
  viewer { login }
  authored: search(type: ISSUE, query: \"is:pr is:open archived:false author:@me sort:created-desc\", first: $first, after: $authored) @include(if: $withAuthored) { ...page }
  assigned: search(type: ISSUE, query: \"is:pr is:open archived:false assignee:@me sort:created-desc\", first: $first, after: $assigned) @include(if: $withAssigned) { ...page }
  review: search(type: ISSUE, query: \"is:pr is:open archived:false review-requested:@me -author:@me sort:created-desc\", first: $first, after: $review) @include(if: $withReview) { ...page }
  reviewed: search(type: ISSUE, query: \"is:pr is:open archived:false reviewed-by:@me -author:@me sort:created-desc\", first: $first, after: $reviewed) @include(if: $withReviewed) { ...page }
}
fragment page on SearchResultItemConnection {
  issueCount
  pageInfo { hasNextPage endCursor }
  nodes { ...pr }
}
fragment pr on PullRequest {
  number title url state isDraft headRefName headRefOid updatedAt mergedAt
  reviewDecision
  mergeable
  mergeStateStatus
  statusCheckRollup { state }
  headRepository { nameWithOwner url }
  baseRepository { nameWithOwner url }
  author { __typename login }
  viewerLatestReview { state }
  reviewRequests(first: $people) {
    totalCount
    nodes { requestedReviewer { __typename ... on Actor { login } } }
  }
  latestOpinionatedReviews(first: $people) {
    totalCount
    nodes {
      state
      viewerDidAuthor
      authorCanPushToRepository
      author { login }
    }
  }
}";

/// Perhaps not in every version of GitHub Enterprise Server.
const OPTIONAL_FIELDS: [&str; 4] = [
    "mergeStateStatus",
    "statusCheckRollup",
    "viewerLatestReview",
    "authorCanPushToRepository",
];

const OUTCOME_QUERY: &str = "\
query($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) { state mergedAt closedAt updatedAt }
  }
}";

/// The only list that tells that a team of the user was asked.
const REVIEW_REQUESTED: &str = "review";

static LIST_QUERY: ListQuery = ListQuery {
    text: OPEN_QUERY,
    optional_fields: &OPTIONAL_FIELDS,
    lists: &[
        ListSpec {
            field: "authored",
            include_variable: "withAuthored",
            cursor_variable: "authored",
            roles: Roles::AUTHOR,
        },
        ListSpec {
            field: "assigned",
            include_variable: "withAssigned",
            cursor_variable: "assigned",
            roles: Roles::ASSIGNEE,
        },
        ListSpec {
            field: REVIEW_REQUESTED,
            include_variable: "withReview",
            cursor_variable: "review",
            roles: Roles::REVIEWER,
        },
        ListSpec {
            field: "reviewed",
            include_variable: "withReviewed",
            cursor_variable: "reviewed",
            roles: Roles::REVIEWER,
        },
    ],
};

struct GitHub;

pub(super) fn open_merge_requests(
    host: &RemoteHost,
    ask: Ask<'_>,
) -> Result<OpenMergeRequests, RemoteError> {
    mr_lists::open_merge_requests(&GitHub, host, ask)
}

impl Dialect for GitHub {
    fn query(&self) -> &'static ListQuery {
        &LIST_QUERY
    }

    fn logged_in_user(&self, answer: &Answer) -> Result<String, RemoteError> {
        match text(&answer.data["viewer"], "login") {
            Some(login) => Ok(login),
            None if answer.errors.is_empty() => Err(unexpected("no viewer")),
            None => Err(RemoteError::Failed(answer.reason())),
        }
    }

    fn lists<'a>(&self, data: &'a Value) -> &'a Value {
        data
    }

    fn read(&self, node: &Value, context: &Context<'_>) -> Option<MergeRequestInfo> {
        Some(MergeRequestInfo {
            host: context.host.clone(),
            target_project: repo(&node["baseRepository"])?,
            number: node["number"].as_u64()?,
            title: text(node, "title")?,
            web_url: text(node, "url")?,
            state: state(&text(node, "state")?),
            draft: node["isDraft"].as_bool(),
            source_branch: text(node, "headRefName")?,
            source_project: repo(&node["headRepository"]),
            head_commit: text(node, "headRefOid"),
            author: text(&node["author"], "login").map(|username| Author {
                username,
                bot: text(&node["author"], "__typename").map(|kind| kind == "Bot"),
            }),
            roles: context.list.roles,
            approval: approval(node, context.is_partial),
            changes_requested: changes_requested(node, context.is_partial),
            own_review: own_review(node, context),
            pipeline: pipeline(node, context.is_partial),
            merge_status: merge_status(node),
            conflicts: conflicts(node),
            updated_at: time(node, "updatedAt"),
            merged_at: time(node, "mergedAt"),
        })
    }
}

pub(super) fn merge_request_outcome(
    project: &str,
    number: u64,
    ask: Ask<'_>,
) -> Result<MergeRequestOutcome, RemoteError> {
    let wrong = |what: &str| RemoteError::Failed(format!("{what}: {project}#{number}"));
    let (owner, name) = project
        .split_once('/')
        .ok_or_else(|| wrong("not a repo of GitHub"))?;
    let short_number = u32::try_from(number).map_err(|_| wrong("the number is too large"))?;
    let answer = ask(
        OUTCOME_QUERY,
        &[
            Variable::Text("owner", owner),
            Variable::Text("name", name),
            Variable::Number("number", short_number),
        ],
    )?;
    // GitHub reports no other error for a repo or a pull request that the user cannot see.
    let is_gone =
        !answer.error_types.is_empty() && answer.error_types.iter().all(|kind| kind == "NOT_FOUND");
    if is_gone {
        return Err(RemoteError::NotFound(format!("{project}#{number}")));
    }
    if !answer.errors.is_empty() {
        return Err(RemoteError::Failed(answer.reason()));
    }
    let pull_request = &answer.data["repository"]["pullRequest"];
    let raw = text(pull_request, "state").ok_or_else(|| unexpected("no state"))?;
    let state = state(&raw);
    // GitHub calls a merged pull request closed as well.
    let closed_at = match state {
        MergeRequestState::Merged => None,
        _ => time(pull_request, "closedAt"),
    };
    Ok(MergeRequestOutcome {
        state,
        merged_at: time(pull_request, "mergedAt"),
        closed_at,
        updated_at: time(pull_request, "updatedAt"),
    })
}

fn unexpected(what: &str) -> RemoteError {
    RemoteError::Failed(format!("unexpected GitHub payload: {what}"))
}

fn state(raw: &str) -> MergeRequestState {
    match raw {
        "OPEN" => MergeRequestState::Open,
        "MERGED" => MergeRequestState::Merged,
        "CLOSED" => MergeRequestState::Closed,
        _ => MergeRequestState::Other(raw.to_string()),
    }
}

fn repo(node: &Value) -> Option<ProjectRef> {
    Some(ProjectRef {
        path: text(node, "nameWithOwner")?,
        web_url: text(node, "url"),
    })
}

/// A list of reviews or of review requests.
struct Listed<'a> {
    nodes: &'a [Value],
    is_complete: bool,
}

fn listed<'a>(node: &'a Value, key: &str) -> Option<Listed<'a>> {
    let nodes = node[key]["nodes"].as_array()?;
    Some(Listed {
        nodes,
        is_complete: node[key]["totalCount"].as_u64() == Some(nodes.len() as u64),
    })
}

/// The last approval, request for changes or dismissed verdict of each person.
fn verdicts(node: &Value) -> Option<Listed<'_>> {
    listed(node, "latestOpinionatedReviews")
}

fn has_state(review: &Value, state: &str) -> bool {
    review["state"].as_str() == Some(state)
}

/// Whether the verdict counts for GitHub. Everybody who can see a public repo can give one.
fn counts(review: &Value) -> Option<bool> {
    review["authorCanPushToRepository"].as_bool()
}

fn approval(node: &Value, is_partial: bool) -> Approval {
    let decision = text(node, "reviewDecision");
    let is_not_needed = !is_partial && node.get("reviewDecision") == Some(&Value::Null);
    // GitHub does not say how many are needed otherwise.
    let none = is_not_needed.then_some(0);
    let approved = match decision.as_deref() {
        Some("APPROVED") => Some(true),
        Some("CHANGES_REQUESTED" | "REVIEW_REQUIRED") => Some(false),
        _ => is_not_needed.then_some(true),
    };
    let is_approved = decision.as_deref() == Some("APPROVED");
    Approval {
        approved,
        required: none,
        left: none,
        // Nobody in the list, although GitHub counts an approval: then somebody is not in it.
        approved_by: approved_by(node).filter(|people| !(people.is_empty() && is_approved)),
    }
}

/// `None` when it is not sure whether somebody has approved.
fn approved_by(node: &Value) -> Option<Vec<String>> {
    let reviews = verdicts(node)?;
    let mut people = Vec::new();
    for review in reviews.nodes {
        if has_state(review, "APPROVED") && counts(review)? {
            people.push(text(&review["author"], "login")?);
        }
    }
    (reviews.is_complete || !people.is_empty()).then_some(people)
}

/// People and teams whose review is asked for now.
struct Requests<'a> {
    people: Vec<&'a str>,
    /// There can be others: teams, or somebody who is hidden from the user.
    has_others: bool,
}

impl Requests<'_> {
    fn has(&self, login: &str) -> bool {
        self.people
            .iter()
            .any(|person| person.eq_ignore_ascii_case(login))
    }
}

fn requests(node: &Value) -> Option<Requests<'_>> {
    let requests = listed(node, "reviewRequests")?;
    let people: Vec<&str> = requests
        .nodes
        .iter()
        .filter_map(|request| request["requestedReviewer"]["login"].as_str())
        .collect();
    Some(Requests {
        has_others: !requests.is_complete || people.len() < requests.nodes.len(),
        people,
    })
}

/// A request for changes ends when the same person is asked for a new review.
fn changes_requested(node: &Value, is_partial: bool) -> Option<bool> {
    let can_be_over = match node.get("reviewDecision")?.as_str() {
        Some("CHANGES_REQUESTED") => return Some(true),
        Some("APPROVED" | "REVIEW_REQUIRED") => true,
        Some(_) => false,
        None => !is_partial,
    };
    let reviews = verdicts(node)?;
    let requests = requests(node)?;
    let mut is_unclear = !reviews.is_complete;
    for review in reviews.nodes {
        let author = review["author"]["login"].as_str();
        let is_asked_again = author.is_some_and(|login| requests.has(login));
        match review["state"].as_str() {
            Some("CHANGES_REQUESTED") if is_asked_again => is_unclear |= !can_be_over,
            Some("CHANGES_REQUESTED") => match counts(review) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => is_unclear = true,
            },
            Some("APPROVED" | "DISMISSED") => {}
            _ => is_unclear = true,
        }
    }
    (!is_unclear).then_some(false)
}

/// The user's review. It is missing again after a new request.
fn own_review(node: &Value, context: &Context<'_>) -> Option<ReviewState> {
    let author = node["author"]["login"].as_str();
    if author.is_some_and(|login| login.eq_ignore_ascii_case(context.user)) {
        return None;
    }
    let given = given_review(node);
    if is_review_requested(node, context, given.is_some()) {
        let has_started = has_state(&node["viewerLatestReview"], "PENDING");
        return Some(match has_started {
            true => ReviewState::Started,
            false => ReviewState::Unreviewed,
        });
    }
    given
}

fn is_review_requested(node: &Value, context: &Context<'_>, has_reviewed: bool) -> bool {
    let requests = requests(node);
    if requests.as_ref().is_some_and(|r| r.has(context.user)) {
        return true;
    }
    // Right after a review, the search still finds the pull request.
    let is_outdated = has_reviewed && requests.is_some_and(|r| !r.has_others);
    context.list.field == REVIEW_REQUESTED && !is_outdated
}

/// A comment after a verdict does not change it.
fn given_review(node: &Value) -> Option<ReviewState> {
    let reviews = verdicts(node);
    let verdict = reviews.as_ref().and_then(|reviews| {
        let mut nodes = reviews.nodes.iter();
        nodes.find(|review| review["viewerDidAuthor"].as_bool() == Some(true))
    });
    if let Some(verdict) = verdict {
        return text(verdict, "state").map(review_state);
    }
    let last = text(&node["viewerLatestReview"], "state").map(review_state)?;
    // The verdict before the comment can be missing in the list.
    let is_unclear = !reviews.is_some_and(|reviews| reviews.is_complete);
    match last {
        ReviewState::Reviewed | ReviewState::Started if is_unclear => None,
        last => Some(last),
    }
}

fn review_state(raw: String) -> ReviewState {
    match raw.as_str() {
        "APPROVED" => ReviewState::Approved,
        "CHANGES_REQUESTED" => ReviewState::RequestedChanges,
        "COMMENTED" => ReviewState::Reviewed,
        "DISMISSED" => ReviewState::Unapproved,
        "PENDING" => ReviewState::Started,
        _ => ReviewState::Other(raw),
    }
}

/// All checks and statuses of the head commit together.
fn pipeline(node: &Value, is_partial: bool) -> Option<PipelineState> {
    let rollup = match node.get("statusCheckRollup")? {
        Value::Null if is_partial => return None,
        Value::Null => return Some(PipelineState::Absent),
        rollup => text(rollup, "state")?,
    };
    Some(match rollup.as_str() {
        "SUCCESS" => PipelineState::Success,
        "FAILURE" | "ERROR" => PipelineState::Failed,
        "PENDING" | "EXPECTED" => PipelineState::InProgress,
        _ => PipelineState::Other(rollup),
    })
}

/// GitHub only says that a merge is blocked. The review is a reason that it confirms elsewhere;
/// other reasons, such as checks or open discussions, would be guesses.
fn merge_status(node: &Value) -> Option<MergeStatus> {
    if node["isDraft"].as_bool() == Some(true) {
        return Some(MergeStatus::Draft);
    }
    let raw = text(node, "mergeStateStatus")?;
    Some(match (raw.as_str(), node["reviewDecision"].as_str()) {
        // With `UNSTABLE`, a check has failed or runs that is not required.
        ("CLEAN" | "HAS_HOOKS" | "UNSTABLE", _) => MergeStatus::Mergeable,
        ("UNKNOWN", _) => MergeStatus::Checking,
        ("DRAFT", _) => MergeStatus::Draft,
        ("DIRTY", _) => MergeStatus::Conflicts,
        ("BEHIND", _) => MergeStatus::NeedsRebase,
        ("BLOCKED", Some("CHANGES_REQUESTED")) => MergeStatus::ChangesRequested,
        ("BLOCKED", Some("REVIEW_REQUIRED")) => MergeStatus::NotApproved,
        _ => MergeStatus::Other(raw),
    })
}

fn conflicts(node: &Value) -> Option<bool> {
    match node["mergeable"].as_str() {
        Some("CONFLICTING") => Some(true),
        Some("MERGEABLE") => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_optional_field_can_be_left_out_alone() {
        mr_lists::tests::check_optional_fields(
            &LIST_QUERY,
            &[("statusCheckRollup", 2), ("viewerLatestReview", 2)],
        );
    }
}
