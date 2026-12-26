//! Answers of GitHub.

use serde_json::{Value, json};
use workpot_core::domain::config::{RemoteHost, RemoteProvider};

pub const AUTHORED: &str = "authored";
pub const ASSIGNED: &str = "assigned";
pub const REQUESTED: &str = "review";
pub const REVIEWED: &str = "reviewed";

pub fn host() -> RemoteHost {
    RemoteHost {
        provider: RemoteProvider::Github,
        host: "github.com".into(),
    }
}

/// A pull request that Jane wrote, that Joe has approved, and that waits for the review of the
/// user, `me`.
pub fn node(number: u64) -> Value {
    let repo = json!({
        "nameWithOwner": "acme/platform",
        "url": "https://github.com/acme/platform",
    });
    json!({
        "number": number,
        "title": "ABC-123 Add a cache",
        "url": format!("https://github.com/acme/platform/pull/{number}"),
        "state": "OPEN",
        "isDraft": false,
        "headRefName": "ABC-123-cache",
        "baseRefName": "main",
        "headRefOid": "1111111111111111111111111111111111111111",
        "updatedAt": "2026-01-02T03:04:05Z",
        "mergedAt": null,
        "reviewDecision": "REVIEW_REQUIRED",
        "mergeable": "MERGEABLE",
        "mergeStateStatus": "BLOCKED",
        "statusCheckRollup": { "state": "SUCCESS" },
        "reviewThreads": threads(&[true]),
        "headRepository": repo,
        "baseRepository": repo,
        "author": { "__typename": "User", "login": "jane" },
        "viewerLatestReview": null,
        "reviewRequests": requests(&["me"]),
        "latestOpinionatedReviews": reviews(&[("joe", "APPROVED")]),
    })
}

pub fn requests(people: &[&str]) -> Value {
    let nodes: Vec<Value> = people
        .iter()
        .map(|login| json!({ "requestedReviewer": { "__typename": "User", "login": login } }))
        .collect();
    list(nodes)
}

/// Discussions, by whether each is resolved.
pub fn threads(resolved: &[bool]) -> Value {
    let nodes = resolved.iter();
    list(nodes.map(|is| json!({ "isResolved": is })).collect())
}

/// A request to a team, which has no login.
pub fn team_request() -> Value {
    list(vec![
        json!({ "requestedReviewer": { "__typename": "Team" } }),
    ])
}

/// The last verdicts of people who may push.
pub fn reviews(verdicts: &[(&str, &str)]) -> Value {
    list(
        verdicts
            .iter()
            .map(|(who, state)| review(who, state))
            .collect(),
    )
}

pub fn review(who: &str, state: &str) -> Value {
    json!({
        "state": state,
        "viewerDidAuthor": who == "me",
        "authorCanPushToRepository": true,
        "author": { "login": who },
    })
}

pub fn list(nodes: Vec<Value>) -> Value {
    json!({ "totalCount": nodes.len(), "nodes": nodes })
}

/// The only page of a search.
pub fn page(nodes: impl IntoIterator<Item = Value>) -> Value {
    let nodes: Vec<Value> = nodes.into_iter().collect();
    json!({
        "issueCount": nodes.len(),
        "pageInfo": { "hasNextPage": false, "endCursor": null },
        "nodes": nodes,
    })
}

/// The searches that are not given find nothing.
pub fn data(searches: &[(&str, Value)]) -> Value {
    let mut data = json!({ "viewer": { "login": "me" } });
    for name in [AUTHORED, ASSIGNED, REQUESTED, REVIEWED] {
        data[name] = page([]);
    }
    for (name, page) in searches {
        data[*name] = page.clone();
    }
    json!({ "data": data })
}
