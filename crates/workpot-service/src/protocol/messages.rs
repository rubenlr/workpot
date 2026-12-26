//! Parameters and results of the methods. A result that is not listed here is a type of
//! `workpot-core`, named beside its [`method`](super::method).
//!
//! No `#[serde(flatten)]` in parameters: serde would first copy all of them into a generic tree,
//! which takes far more memory than the request.

use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::{Path, PathBuf};
use workpot_core::services::catalog_status::{LocalSyncRun, RemoteSyncRun, RepoCounts};
use workpot_core::services::remote_catalog::{RemoteRepoRecord, RemoteSourceStatus};
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::ConvertTarget;
use workpot_core::{BranchListItem, RepoRecord};

/// The service has another working directory than its clients, so a relative path would silently
/// name something else.
fn absolute_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    let path = PathBuf::deserialize(deserializer)?;
    require_absolute(&path)?;
    Ok(path)
}

fn optional_absolute_path<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PathBuf>, D::Error> {
    let path = Option::<PathBuf>::deserialize(deserializer)?;
    path.as_deref().map(require_absolute).transpose()?;
    Ok(path)
}

fn require_absolute<E: Error>(path: &Path) -> Result<(), E> {
    if path.is_absolute() {
        Ok(())
    } else {
        Err(E::custom(format!(
            "path must be absolute: {}",
            path.display()
        )))
    }
}

/// A text or `null`, as `Option`. But a field of this type that is left out or misspelled is an
/// error, so that it does not pass for `null`. (`serde(transparent)` would make it one.)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Nullable(pub Option<String>);

impl Nullable {
    pub fn as_deref(&self) -> Option<&str> {
        self.0.as_deref()
    }
}

impl From<Option<&str>> for Nullable {
    fn from(text: Option<&str>) -> Self {
        Self(text.map(str::to_string))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathParams {
    #[serde(deserialize_with = "absolute_path")]
    pub path: PathBuf,
}

/// A repo as the user names it: absolute path, alias, name, or a remote repo that is not cloned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoParams {
    pub repo: String,
    /// Where `repo` leads when it is a relative path, which only the client can tell. It wins over
    /// aliases and names if the catalog has a repo there.
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
}

impl From<&str> for RepoParams {
    fn from(repo: &str) -> Self {
        Self {
            repo: repo.to_string(),
            path: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConvertParams {
    #[serde(deserialize_with = "absolute_path")]
    pub path: PathBuf,
    pub to: ConvertTarget,
    /// Required, so that a misspelled name does not convert for real.
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    pub tag: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetPinnedParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAliasParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    /// `null` clears the alias.
    pub alias: Nullable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetNotesParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    /// `null` clears the notes.
    pub notes: Nullable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HideBranchParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    pub branch: String,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncBranchParams {
    /// As in [`RepoParams`].
    pub repo: String,
    /// As in [`RepoParams`].
    #[serde(
        default,
        deserialize_with = "optional_absolute_path",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<PathBuf>,
    /// `null` stands for the branch that is checked out.
    pub branch: Nullable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteNameParams {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetRemoteParams {
    pub name: String,
    /// Fields that are left out stay as they are.
    pub changes: RemotePatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludeParams {
    pub glob: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveRootParams {
    #[serde(deserialize_with = "absolute_path")]
    pub path: PathBuf,
    /// Keep the repos under this root in the catalog until the next sync. Required, so that a
    /// misspelled name does not remove them.
    pub skip_prune: bool,
}

/// For `sync.full` and `sync.remote`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncParams {
    /// Delete the local clones whose repo is gone from its host, in this run only. A service that
    /// knows this parameter answers with
    /// [`RemoteSyncSummary::prune_local`](workpot_core::services::remote_catalog_sync::RemoteSyncSummary::prune_local).
    pub prune_local: bool,
}

/// No parameters, or nothing to report beyond success.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Empty {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub service_version: String,
    pub protocol: u32,
    pub pid: u32,
    /// Unix seconds.
    pub started_at: i64,
}

/// What the service knows about itself and the catalog. Nothing here is read from a repo.
///
/// `workpot status --json` prints these fields as they are, so `docs/json-output.md` describes
/// them, and the rules there apply. A field added later needs `#[serde(default)]`: after an
/// upgrade, the service that still runs does not send it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub sync: SyncStatus,
    pub catalog: RepoCounts,
    pub problems: Vec<Problem>,
    /// Hosts that can have MRs of the user.
    #[serde(default)]
    pub merge_request_hosts: Option<Vec<MergeRequestHost>>,
    #[serde(default)]
    pub notifications: Option<NotificationStatus>,
}

/// Whether the user is told about their MRs. Printed as it is, like the fields of [`Status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationStatus {
    /// See [`notification_state`](super::notification_state).
    pub state: String,
    /// Why the last one was not shown. Safe to show.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub running: Option<RunningSync>,
    pub last_local: Option<LocalSyncRun>,
    pub last_remote: Vec<RemoteSyncRun>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunningSync {
    /// `full`, `local` or `remote`.
    pub scope: String,
    pub started_at: i64,
}

/// One host and how polling it goes.
///
/// `workpot mrs --json` and `workpot status --json` print these fields as they are, like the ones of
/// [`Status`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequestHost {
    pub host: String,
    /// `github` or `gitlab`. `None` when there is no login and the name does not tell.
    pub provider: Option<String>,
    /// See [`host_state`](super::host_state).
    pub state: String,
    pub last_success_at: Option<i64>,
    /// `None` when polling is off.
    pub next_attempt_at: Option<i64>,
    /// Why the last poll failed. Safe to show.
    pub error: Option<String>,
    /// Why MRs can be missing although the last poll went well.
    pub incomplete: Option<String>,
}

/// An open MR that concerns the user. Titles, names and branches are written by other people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequest {
    /// `needs_you`, `failing`, `ready`, `waiting` or `draft`.
    pub status: String,
    /// As people write it: `!12` on GitLab, `#12` on GitHub.
    pub reference: String,
    pub title: String,
    pub web_url: String,
    pub host: String,
    pub provider: String,
    /// The project that it merges into, for example `acme/platform/api`.
    pub project: String,
    pub number: u64,
    pub source_branch: String,
    pub target_branch: Option<String>,
    pub author: Option<String>,
    pub is_author: bool,
    pub is_assignee: bool,
    pub is_reviewer: bool,
    /// Whether a bot that updates dependencies has written it.
    pub is_from_dependency_bot: bool,
    /// Where its branch is checked out.
    pub checkouts: Vec<MergeRequestCheckout>,
    pub updated_at: Option<i64>,
    /// When the host has told this.
    pub fetched_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequestCheckout {
    /// A main checkout or a linked worktree.
    pub path: PathBuf,
    /// The repo of the catalog that it belongs to.
    pub repo: Option<PathBuf>,
}

/// In the order in which they are shown: those from bots that update dependencies come last. Within
/// both groups by status, those that need the user first, and then the latest change first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeRequestList {
    pub hosts: Vec<MergeRequestHost>,
    pub merge_requests: Vec<MergeRequest>,
}

/// Which MR an event is about. No title: an event carries no texts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventMergeRequest {
    pub host: String,
    pub project: String,
    pub number: u64,
    /// The status before, as in [`MergeRequest::status`]. `None` when it was not in the list.
    pub before: Option<String>,
    /// `None` when it is not in the list any more.
    pub after: Option<String>,
}

/// The answer that starts the stream of events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subscribed {
    /// Number of the last event before the stream. The first one in it has the next number.
    pub seq: u64,
}

/// Something that the user should know about, and may have to do something about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    /// See [`problem_code`](super::problem_code).
    pub code: String,
    pub message: String,
}

impl Problem {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

/// Files that the service uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paths {
    pub config: PathBuf,
    pub database: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoList {
    pub repos: Vec<RepoRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnclonedRepoList {
    pub repos: Vec<RemoteRepoRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedRepo {
    /// Catalog path, or the planned clone path of a repo that is not cloned.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSourceList {
    pub remotes: Vec<RemoteSourceStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcludeList {
    pub excludes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootList {
    pub roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagList {
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchList {
    pub branches: Vec<BranchListItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchedWorktree {
    /// For a bare repo one of its linked worktrees, otherwise the repo itself.
    pub folder: PathBuf,
}
