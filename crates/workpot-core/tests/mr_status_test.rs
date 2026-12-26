//! Every cell of the status table, the order of its rules, and unknown facts.

#![allow(clippy::disallowed_methods)]

mod mr_data;

use mr_data::merge_request;
use workpot_core::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestState, MergeStatus, PipelineState, ReviewState,
    Roles,
};
use workpot_core::services::mr_status::MrStatus::{self, Draft, Failing, NeedsYou, Ready, Waiting};

type Edit = fn(&mut MergeRequestInfo);

/// Of everybody who is not only a reviewer.
const OWN_ROLES: [Roles; 4] = [
    Roles::AUTHOR,
    Roles::ASSIGNEE,
    Roles {
        author: true,
        assignee: false,
        reviewer: true,
    },
    Roles {
        author: false,
        assignee: true,
        reviewer: true,
    },
];

/// Approved, checked and free to merge, unless `edits` say otherwise.
fn status(roles: Roles, edits: &[Edit]) -> MrStatus {
    let mut info = merge_request(1);
    info.roles = roles;
    for edit in edits {
        edit(&mut info);
    }
    MrStatus::of(&info).expect("open")
}

fn check(name: &str, edits: &[Edit], as_owner: MrStatus, as_reviewer: MrStatus) {
    for roles in OWN_ROLES {
        assert_eq!(status(roles, edits), as_owner, "{name}, {roles:?}");
    }
    assert_eq!(
        status(Roles::REVIEWER, edits),
        as_reviewer,
        "{name}, reviewer"
    );
}

const DRAFT: Edit = |mr| mr.draft = Some(true);
const FAILED: Edit = |mr| mr.pipeline = Some(PipelineState::Failed);
const CONFLICTS: Edit = |mr| mr.conflicts = Some(true);
const CHANGES_REQUESTED: Edit = |mr| mr.changes_requested = Some(true);
const DISCUSSIONS: Edit = |mr| mr.merge_status = Some(MergeStatus::OpenDiscussions);
const REVIEW_MISSING: Edit = |mr| mr.own_review = Some(ReviewState::Unreviewed);
/// What GitHub says instead of [`DISCUSSIONS`].
const BLOCKED: Edit = |mr| mr.merge_status = Some(MergeStatus::Other("BLOCKED".into()));
const HAS_DISCUSSIONS: Edit = |mr| mr.open_discussions = Some(true);
const NOT_APPROVED: Edit = |mr| mr.approval.approved = Some(false);
const NEEDS_REBASE: Edit = |mr| mr.merge_status = Some(MergeStatus::NeedsRebase);
const PIPELINE_REQUIRED: Edit = |mr| mr.merge_status = Some(MergeStatus::PipelineMustSucceed);
const MANUAL: Edit = |mr| mr.pipeline = Some(PipelineState::Manual);

#[test]
fn each_rule_for_both_kinds_of_users() {
    let table: &[(&str, &[Edit], MrStatus, MrStatus)] = &[
        ("nothing in the way", &[], Ready, Waiting),
        ("draft", &[DRAFT], Draft, Draft),
        ("failed pipeline", &[FAILED], Failing, Waiting),
        ("conflicts", &[CONFLICTS], Failing, Waiting),
        ("changes requested", &[CHANGES_REQUESTED], NeedsYou, Waiting),
        ("open discussions", &[DISCUSSIONS], NeedsYou, Waiting),
        (
            "blocked, with discussions",
            &[BLOCKED, HAS_DISCUSSIONS],
            NeedsYou,
            Waiting,
        ),
        ("blocked for another reason", &[BLOCKED], Waiting, Waiting),
        (
            "discussions that do not block",
            &[HAS_DISCUSSIONS],
            Ready,
            Waiting,
        ),
        ("own review missing", &[REVIEW_MISSING], Ready, NeedsYou),
        ("not approved", &[NOT_APPROVED], Waiting, Waiting),
        ("needs a rebase", &[NEEDS_REBASE], NeedsYou, Waiting),
        (
            "required pipeline waits for somebody",
            &[PIPELINE_REQUIRED, MANUAL],
            NeedsYou,
            Waiting,
        ),
        (
            "rebase, but the pipeline failed",
            &[NEEDS_REBASE, FAILED],
            Failing,
            Waiting,
        ),
    ];
    for (name, edits, as_owner, as_reviewer) in table {
        check(name, edits, *as_owner, *as_reviewer);
    }
}

#[test]
fn first_rule_that_matches_wins() {
    let everything: &[Edit] = &[
        DRAFT,
        FAILED,
        CHANGES_REQUESTED,
        DISCUSSIONS,
        NOT_APPROVED,
        REVIEW_MISSING,
    ];
    let expected = [
        (Draft, Draft),
        (Failing, NeedsYou),
        (NeedsYou, NeedsYou),
        (NeedsYou, NeedsYou),
        (Waiting, NeedsYou),
        (Ready, NeedsYou),
    ];
    for (first, (as_owner, as_reviewer)) in expected.into_iter().enumerate() {
        check("order", &everything[first..], as_owner, as_reviewer);
    }
}

#[test]
fn reviewer_is_needed_until_they_have_said_something() {
    let read = |review: Option<ReviewState>| {
        let mut info = merge_request(1);
        (info.roles, info.own_review) = (Roles::REVIEWER, review);
        MrStatus::of(&info)
    };
    for (review, expected) in [
        (Some(ReviewState::Unreviewed), NeedsYou),
        (Some(ReviewState::Started), NeedsYou),
        (Some(ReviewState::Unapproved), NeedsYou),
        (Some(ReviewState::Reviewed), Waiting),
        (Some(ReviewState::RequestedChanges), Waiting),
        (Some(ReviewState::Approved), Waiting),
        (Some(ReviewState::Other("NEW".into())), Waiting),
        (None, Waiting),
    ] {
        assert_eq!(read(review.clone()), Some(expected), "{review:?}");
    }
}

#[test]
fn only_the_word_of_the_host_makes_it_ready() {
    let read = |merge_status: Option<MergeStatus>| {
        let mut info = merge_request(1);
        info.merge_status = merge_status;
        MrStatus::of(&info)
    };
    for (merge_status, expected) in [
        (Some(MergeStatus::Mergeable), Ready),
        (Some(MergeStatus::Checking), Waiting),
        // Contradicts the other facts, which count.
        (Some(MergeStatus::Draft), Waiting),
        (Some(MergeStatus::ChangesRequested), Waiting),
        (Some(MergeStatus::Conflicts), Waiting),
        (Some(MergeStatus::NotApproved), Waiting),
        (Some(MergeStatus::OpenDiscussions), NeedsYou),
        (Some(MergeStatus::PipelineMustSucceed), Waiting),
        (Some(MergeStatus::PipelineRunning), Waiting),
        (Some(MergeStatus::NeedsRebase), NeedsYou),
        (Some(MergeStatus::NotOpen), Waiting),
        (Some(MergeStatus::Other("mergeable".into())), Waiting),
        (None, Waiting),
    ] {
        assert_eq!(
            read(merge_status.clone()),
            Some(expected),
            "{merge_status:?}"
        );
    }
}

#[test]
fn pipeline_that_the_host_does_not_wait_for_does_not_matter_unless_it_failed() {
    for (pipeline, expected) in [
        (Some(PipelineState::Failed), Failing),
        (Some(PipelineState::Success), Ready),
        (Some(PipelineState::InProgress), Ready),
        (Some(PipelineState::Absent), Ready),
        (Some(PipelineState::Canceled), Ready),
        (Some(PipelineState::Skipped), Ready),
        (Some(PipelineState::Manual), Ready),
        (Some(PipelineState::Other("NEW".into())), Ready),
        (None, Ready),
    ] {
        let mut info = merge_request(1);
        info.pipeline = pipeline.clone();
        assert_eq!(MrStatus::of(&info), Some(expected), "{pipeline:?}");
    }
}

#[test]
fn required_pipeline_needs_the_user_when_it_does_not_go_on_by_itself() {
    for (pipeline, expected) in [
        (Some(PipelineState::Canceled), NeedsYou),
        (Some(PipelineState::Manual), NeedsYou),
        (Some(PipelineState::Failed), Failing),
        (Some(PipelineState::Success), Waiting),
        (Some(PipelineState::InProgress), Waiting),
        (Some(PipelineState::Absent), Waiting),
        (Some(PipelineState::Skipped), Waiting),
        (Some(PipelineState::Other("NEW".into())), Waiting),
        (None, Waiting),
    ] {
        let mut info = merge_request(1);
        PIPELINE_REQUIRED(&mut info);
        info.pipeline = pipeline.clone();
        assert_eq!(MrStatus::of(&info), Some(expected), "{pipeline:?}");
    }
}

#[test]
fn approval_that_is_not_needed_or_not_known() {
    let read = |approved, required| {
        let mut info = merge_request(1);
        info.approval = Approval {
            approved,
            required,
            ..Approval::default()
        };
        MrStatus::of(&info)
    };
    assert_eq!(read(Some(true), Some(0)), Some(Ready));
    assert_eq!(read(None, Some(0)), Some(Ready));
    assert_eq!(read(Some(false), Some(0)), Some(Waiting));
    assert_eq!(read(None, Some(1)), Some(Waiting));
    assert_eq!(read(None, None), Some(Waiting));
}

#[test]
fn merge_status_stands_in_for_a_fact_that_is_not_known() {
    let cases: [(Edit, MergeStatus, MrStatus); 3] = [
        (|mr| mr.draft = None, MergeStatus::Draft, Draft),
        (|mr| mr.conflicts = None, MergeStatus::Conflicts, Failing),
        (
            |mr| mr.changes_requested = None,
            MergeStatus::ChangesRequested,
            NeedsYou,
        ),
    ];
    for (forget, merge_status, expected) in cases {
        let mut info = merge_request(1);
        forget(&mut info);
        assert_eq!(MrStatus::of(&info), Some(Ready));
        info.merge_status = Some(merge_status);
        assert_eq!(MrStatus::of(&info), Some(expected));
    }
}

#[test]
fn only_an_open_one_has_a_status() {
    for (state, expected) in [
        (MergeRequestState::Open, Some(Ready)),
        (MergeRequestState::Merging, Some(Waiting)),
        (MergeRequestState::Other("NEW".into()), Some(Waiting)),
        (MergeRequestState::Merged, None),
        (MergeRequestState::Closed, None),
    ] {
        let mut info = merge_request(1);
        info.state = state.clone();
        assert_eq!(MrStatus::of(&info), expected, "{state:?}");
    }
}

#[test]
fn dependency_bot_has_the_status_of_everybody_else() {
    let mut info = merge_request(1);
    info.roles = Roles::REVIEWER;
    info.own_review = Some(ReviewState::Unreviewed);
    info.author = Some(Author {
        username: "renovate".into(),
        bot: Some(true),
    });
    assert!(info.is_from_dependency_bot());
    assert_eq!(MrStatus::of(&info), Some(NeedsYou));
}

#[test]
fn names_are_the_documented_ones() {
    let names = [NeedsYou, Failing, Ready, Waiting, Draft].map(MrStatus::as_str);
    assert_eq!(names, ["needs_you", "failing", "ready", "waiting", "draft"]);
}
