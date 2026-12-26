//! The one status of an MR that the user sees. It is worked out here only, and never stored.

use crate::domain::merge_request::{
    MergeRequestInfo, MergeRequestState, MergeStatus, PipelineState, ReviewState,
};

/// See `docs/sync.md` for what each of them means to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MrStatus {
    NeedsYou,
    Failing,
    Ready,
    Waiting,
    Draft,
}

impl MrStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs_you",
            Self::Failing => "failing",
            Self::Ready => "ready",
            Self::Waiting => "waiting",
            Self::Draft => "draft",
        }
    }

    /// `None` for an MR that is merged or closed.
    pub fn of(merge_request: &MergeRequestInfo) -> Option<Self> {
        match merge_request.state {
            MergeRequestState::Merged | MergeRequestState::Closed => None,
            // Nothing is left to do for anybody, or nobody knows what.
            MergeRequestState::Merging | MergeRequestState::Other(_) => Some(Self::Waiting),
            MergeRequestState::Open => Some(of_open(&Facts(merge_request))),
        }
    }
}

/// The first rule that matches wins. An unknown fact matches no rule, so it ends as `Waiting`.
fn of_open(facts: &Facts<'_>) -> MrStatus {
    if facts.is_draft() {
        return MrStatus::Draft;
    }
    if !facts.is_own() {
        return if facts.is_own_review_missing() {
            MrStatus::NeedsYou
        } else {
            MrStatus::Waiting
        };
    }
    if facts.has_failed_pipeline() || facts.has_conflicts() {
        MrStatus::Failing
    } else if facts.has_requested_changes()
        || facts.is_blocked_by_discussions()
        || facts.needs_rebase()
        || facts.is_blocked_by_idle_pipeline()
    {
        MrStatus::NeedsYou
    } else if facts.has_approvals() && facts.is_mergeable() {
        MrStatus::Ready
    } else {
        MrStatus::Waiting
    }
}

/// Where the host tells the same twice, the fact itself counts and the merge status only stands in
/// for it. The status can be from before: see `keep_known_facts` in `merge_requests`.
struct Facts<'a>(&'a MergeRequestInfo);

impl Facts<'_> {
    fn merge_status_is(&self, status: MergeStatus) -> bool {
        self.0.merge_status == Some(status)
    }

    /// An assignee counts like the author.
    fn is_own(&self) -> bool {
        self.0.roles.author || self.0.roles.assignee
    }

    fn is_draft(&self) -> bool {
        let is_draft = self.0.draft;
        is_draft.unwrap_or_else(|| self.merge_status_is(MergeStatus::Draft))
    }

    fn is_own_review_missing(&self) -> bool {
        self.0
            .own_review
            .as_ref()
            .is_some_and(ReviewState::is_missing)
    }

    fn has_failed_pipeline(&self) -> bool {
        self.0.pipeline == Some(PipelineState::Failed)
    }

    fn has_conflicts(&self) -> bool {
        let conflicts = self.0.conflicts;
        conflicts.unwrap_or_else(|| self.merge_status_is(MergeStatus::Conflicts))
    }

    fn has_requested_changes(&self) -> bool {
        let requested = self.0.changes_requested;
        requested.unwrap_or_else(|| self.merge_status_is(MergeStatus::ChangesRequested))
    }

    /// GitLab names them as the reason. GitHub only says that something blocks the merge.
    fn is_blocked_by_discussions(&self) -> bool {
        let is_blocked = !matches!(
            self.0.merge_status,
            None | Some(MergeStatus::Mergeable | MergeStatus::Checking)
        );
        self.merge_status_is(MergeStatus::OpenDiscussions)
            || (is_blocked && self.0.open_discussions == Some(true))
    }

    fn needs_rebase(&self) -> bool {
        self.merge_status_is(MergeStatus::NeedsRebase)
    }

    /// The pipeline has to succeed, and does not go on until somebody starts it or a job of it.
    fn is_blocked_by_idle_pipeline(&self) -> bool {
        let is_idle = matches!(
            self.0.pipeline,
            Some(PipelineState::Canceled | PipelineState::Manual)
        );
        is_idle && self.merge_status_is(MergeStatus::PipelineMustSucceed)
    }

    /// Also when none are needed. Not whether somebody has approved.
    fn has_approvals(&self) -> bool {
        let approval = &self.0.approval;
        approval.approved.unwrap_or(approval.required == Some(0))
    }

    fn is_mergeable(&self) -> bool {
        self.merge_status_is(MergeStatus::Mergeable)
    }
}
