//! What each host is asked for. The text of the queries is in the `.graphql` files.

use super::mr_lists::{ListQuery, ListSpec};
use crate::domain::merge_request::Roles;

/// The list of GitHub that tells that the user was asked, also when it was a team of theirs.
pub(super) const REVIEW_REQUESTED: &str = "review";

/// GitLab limits the complexity of a query. This one costs about 240 of the 250 that a normal user
/// has by default, with the page size of `mr_lists`.
pub(super) static GITLAB: ListQuery = ListQuery {
    text: include_str!("gitlab_open.graphql"),
    optional_fields: &[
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
    ],
    lists: &[
        list(
            "authoredMergeRequests",
            "withAuthored",
            "authored",
            Roles::AUTHOR,
        ),
        list(
            "assignedMergeRequests",
            "withAssigned",
            "assigned",
            Roles::ASSIGNEE,
        ),
        list(
            "reviewRequestedMergeRequests",
            "withReview",
            "review",
            Roles::REVIEWER,
        ),
    ],
};

/// Costs 6 of the 5000 points that a user has in an hour: one for each 100 connections, and there
/// are three for each of the 50 pull requests in the four lists.
///
/// - Archived repos are left out, as on GitHub's own page. Nobody can merge or review there.
/// - `review-requested` also finds requests to a team of the user. After a review, a pull request
///   is no longer in there, so `reviewed-by` finds those that wait for something else.
/// - A team of the user can be asked to review a pull request that the user wrote.
pub(super) static GITHUB: ListQuery = ListQuery {
    text: include_str!("github_open.graphql"),
    // Perhaps not in every version of GitHub Enterprise Server.
    optional_fields: &[
        "mergeStateStatus",
        "statusCheckRollup",
        "reviewThreads",
        "viewerLatestReview",
        "authorCanPushToRepository",
    ],
    lists: &[
        list("authored", "withAuthored", "authored", Roles::AUTHOR),
        list("assigned", "withAssigned", "assigned", Roles::ASSIGNEE),
        list(REVIEW_REQUESTED, "withReview", "review", Roles::REVIEWER),
        list("reviewed", "withReviewed", "reviewed", Roles::REVIEWER),
    ],
};

const fn list(
    field: &'static str,
    include_variable: &'static str,
    cursor_variable: &'static str,
    roles: Roles,
) -> ListSpec {
    ListSpec {
        field,
        include_variable,
        cursor_variable,
        roles,
    }
}
