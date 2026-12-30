//! What a host says about a merge request (GitLab) or pull request (GitHub), called MR here.
//!
//! These are facts, not a judgement: the status that the user sees is derived elsewhere. `None`
//! means that the host did not say, which is never the same as "no". The `Other` variants keep a
//! value that this version does not know.
//!
//! Titles, branch names and user names are written by other people. Never put them into a shell
//! string.

use crate::domain::config::{RemoteHost, RemoteProvider};

/// An open MR that concerns the logged-in user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequestInfo {
    pub host: RemoteHost,
    /// Project that the MR merges into. It identifies the MR together with `host` and `number`.
    pub target_project: ProjectRef,
    /// The number that people use, `iid` on GitLab.
    pub number: u64,
    pub title: String,
    pub web_url: String,
    pub state: MergeRequestState,
    pub draft: Option<bool>,
    pub source_branch: String,
    pub target_branch: Option<String>,
    /// Project of the source branch: another one than the target for a fork. `None` when it was
    /// deleted or is hidden from the user.
    pub source_project: Option<ProjectRef>,
    pub head_commit: Option<String>,
    /// `None` when the account was deleted.
    pub author: Option<Author>,
    pub roles: Roles,
    pub approval: Approval,
    /// Whether a reviewer has asked for changes.
    pub changes_requested: Option<bool>,
    /// The user's own review, `Unreviewed` also when it was asked for once more after a verdict.
    /// `None` when the user is no reviewer, or when the host did not say.
    pub own_review: Option<ReviewState>,
    pub pipeline: Option<PipelineState>,
    /// Page of that pipeline, when the host says. Not stored: only who has just asked the host
    /// knows it. See [`MergeRequestInfo::pipeline_page`].
    pub pipeline_url: Option<String>,
    pub merge_status: Option<MergeStatus>,
    /// `None` also while the host has not checked the branch yet.
    pub conflicts: Option<bool>,
    /// Whether a discussion is not resolved. GitLab only says so when that is the reason that it
    /// gives for not merging. On GitHub it is known for every MR with up to 50 discussions.
    pub open_discussions: Option<bool>,
    /// Unix seconds, as all times here.
    pub updated_at: Option<i64>,
    pub merged_at: Option<i64>,
}

/// What identifies an MR. No host speaks two APIs, so the provider is not a part of it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MergeRequestKey {
    /// In lower case.
    pub host: String,
    /// Path of the project that the MR merges into.
    pub project: String,
    pub number: u64,
}

impl MergeRequestInfo {
    /// How people of its host write its number.
    pub fn reference(&self) -> String {
        let sign = match self.host.provider {
            RemoteProvider::Gitlab => '!',
            RemoteProvider::Github => '#',
        };
        format!("{sign}{}", self.number)
    }

    /// Where the user sees why the pipeline failed: its own page, or else the list in the MR.
    pub fn pipeline_page(&self) -> String {
        let tab = match self.host.provider {
            RemoteProvider::Gitlab => "pipelines",
            RemoteProvider::Github => "checks",
        };
        self.pipeline_url
            .clone()
            .unwrap_or_else(|| format!("{}/{tab}", self.web_url))
    }

    pub fn key(&self) -> MergeRequestKey {
        MergeRequestKey {
            host: self.host.host.to_ascii_lowercase(),
            project: self.target_project.path.clone(),
            number: self.number,
        }
    }

    /// Whether a bot that updates dependencies wrote it. Such MRs are listed apart, and never
    /// cause a notification.
    pub fn is_from_dependency_bot(&self) -> bool {
        self.author
            .as_ref()
            .is_some_and(|author| is_dependency_bot(&author.username))
    }
}

/// Goes by the name alone. A self-hosted Renovate is often a normal user for the host, and other
/// bots are treated like people.
pub fn is_dependency_bot(username: &str) -> bool {
    const NAMES: [&str; 2] = ["renovate", "dependabot"];
    let username = username.to_ascii_lowercase();
    NAMES.iter().any(|name| username.contains(name))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRef {
    /// Full path on the host, e.g. `acme/platform/api`.
    pub path: String,
    pub web_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Author {
    pub username: String,
    /// What the host says. See [`is_dependency_bot`] for the question that matters.
    pub bot: Option<bool>,
}

/// What the logged-in user has to do with an MR; several can hold at once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Roles {
    pub author: bool,
    pub assignee: bool,
    pub reviewer: bool,
}

impl Roles {
    pub const AUTHOR: Self = Self {
        author: true,
        assignee: false,
        reviewer: false,
    };
    pub const ASSIGNEE: Self = Self {
        author: false,
        assignee: true,
        reviewer: false,
    };
    pub const REVIEWER: Self = Self {
        author: false,
        assignee: false,
        reviewer: true,
    };

    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self {
            author: self.author || other.author,
            assignee: self.assignee || other.assignee,
            reviewer: self.reviewer || other.reviewer,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Approval {
    /// The host's own verdict. True as well when no approval is needed, and it can be true while
    /// some are still `left`. Ask [`Approval::is_given`] whether somebody has approved.
    pub approved: Option<bool>,
    pub required: Option<u32>,
    pub left: Option<u32>,
    /// User names, not necessarily all of them. On GitHub without those who may not push, because
    /// their approval does not count there.
    pub approved_by: Option<Vec<String>>,
}

impl Approval {
    /// Whether at least one person has approved.
    pub fn is_given(&self) -> Option<bool> {
        self.approved_by.as_ref().map(|people| !people.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeRequestState {
    Open,
    /// The host is merging it right now. Not in the list of open MRs any more, so ask again later.
    Merging,
    Merged,
    Closed,
    Other(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewState {
    Unreviewed,
    Started,
    /// Has commented without a verdict.
    Reviewed,
    RequestedChanges,
    Approved,
    /// The approval was taken back, or a verdict was dismissed. The review is missing again.
    Unapproved,
    Other(String),
}

impl ReviewState {
    /// Whether the user has yet to give a verdict or a comment.
    pub fn is_missing(&self) -> bool {
        matches!(self, Self::Unreviewed | Self::Started | Self::Unapproved)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelineState {
    /// None for the head commit that the user can see. Also right after a push, and when the user
    /// may not read pipelines, so it does not mean "passed".
    Absent,
    /// Waits or runs.
    InProgress,
    Success,
    Failed,
    Canceled,
    Skipped,
    /// Waits for somebody to start a job. Neither a success nor a failure.
    Manual,
    Other(String),
}

/// Whether the host would merge it now, or the reason it gives first for not doing so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeStatus {
    Mergeable,
    /// The host does not know yet.
    Checking,
    Draft,
    NotApproved,
    ChangesRequested,
    OpenDiscussions,
    /// The pipeline has to succeed and has not: it failed, or it waits for somebody.
    PipelineMustSucceed,
    PipelineRunning,
    Conflicts,
    NeedsRebase,
    NotOpen,
    /// Any other reason, or a value that is not known here. Never "mergeable".
    Other(String),
}

/// The open MRs that the logged-in user wrote, is assigned to or is asked to review. One MR is one
/// entry, whatever the number of roles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenMergeRequests {
    /// User name of the login.
    pub user: String,
    pub merge_requests: Vec<MergeRequestInfo>,
    /// Why MRs can be missing or facts were not read. Fields that this version of the host does not
    /// have do not count. Only from a complete answer follows that an MR that is not in it is being
    /// merged, is no longer open or no longer concerns the user.
    pub incomplete: Option<String>,
}

impl OpenMergeRequests {
    pub fn is_complete(&self) -> bool {
        self.incomplete.is_none()
    }
}

/// What became of one MR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequestOutcome {
    pub state: MergeRequestState,
    pub merged_at: Option<i64>,
    pub closed_at: Option<i64>,
    pub updated_at: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dependency_bots_are_known_by_name() {
        for name in [
            "renovate",
            "srv.renovate",
            "Renovate-Bot",
            "dependabot",
            "dependabot[bot]",
        ] {
            assert!(is_dependency_bot(name), "{name}");
        }
        for name in ["jane", "release-bot", "project_1_bot", "renova", ""] {
            assert!(!is_dependency_bot(name), "{name}");
        }
    }

    #[test]
    fn approval_that_nobody_gave_is_not_given() {
        let nobody = Approval {
            approved: Some(true),
            required: Some(0),
            left: Some(0),
            approved_by: Some(Vec::new()),
        };
        assert_eq!(nobody.is_given(), Some(false));
        let somebody = Approval {
            approved_by: Some(vec!["jane".into()]),
            ..nobody
        };
        assert_eq!(somebody.is_given(), Some(true));
        assert_eq!(Approval::default().is_given(), None);
    }
}
