//! Answers of GitLab.

use serde_json::{Value, json};
use workpot_core::domain::config::{RemoteHost, RemoteProvider};

pub const AUTHORED: &str = "authoredMergeRequests";
pub const ASSIGNED: &str = "assignedMergeRequests";
pub const REVIEW: &str = "reviewRequestedMergeRequests";

pub fn host() -> RemoteHost {
    RemoteHost {
        provider: RemoteProvider::Gitlab,
        host: "git.example.com".into(),
    }
}

/// A merge request that Jane wrote and that waits for the review of the user, `me`.
pub fn node(number: u64) -> Value {
    json!({
        "iid": number.to_string(),
        "title": "ABC-123 Add a cache",
        "webUrl": format!("https://git.example.com/acme/platform/-/merge_requests/{number}"),
        "state": "opened",
        "draft": false,
        "sourceBranch": "ABC-123-cache",
        "targetBranch": "main",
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

pub fn page(nodes: impl IntoIterator<Item = Value>) -> Value {
    page_before(None, nodes)
}

pub fn page_before(next: Option<&str>, nodes: impl IntoIterator<Item = Value>) -> Value {
    json!({
        "pageInfo": { "hasNextPage": next.is_some(), "endCursor": next },
        "nodes": nodes.into_iter().collect::<Vec<Value>>(),
    })
}

/// The lists that are not given are empty.
pub fn data(lists: &[(&str, Value)]) -> Value {
    let mut user = json!({ "username": "me" });
    for name in [AUTHORED, ASSIGNED, REVIEW] {
        user[name] = page([]);
    }
    for (name, page) in lists {
        user[*name] = page.clone();
    }
    json!({ "data": { "currentUser": user } })
}
