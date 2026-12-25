use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const SOURCE_MANUAL: &str = "manual";
pub const SOURCE_SCAN: &str = "scan";
pub const BRANCH_UNBORN: &str = "unborn";

/// Catalog checkout row. Maps to the `locations` SQLite table (formerly `repos`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoRecord {
    pub path: PathBuf,
    pub name: String,
    pub registered_at: i64,
    pub source: String,
    pub git_common_dir: String,
    pub branch: Option<String>,
    /// Full id of the commit that is checked out. `None` before the first commit, and from a
    /// service that does not send it yet.
    #[serde(default)]
    pub head_commit: Option<String>,
    pub is_dirty: Option<bool>, // None = bare repo (D-13); false = clean; true = dirty
    pub ahead: Option<i64>,     // None = no upstream (D-04)
    pub behind: Option<i64>,    // None = no upstream (D-04)
    pub git_refreshed_at: Option<i64>, // None = never refreshed (D-06)
    pub git_state_error: Option<String>, // last failure message (D-09)
    pub last_opened_at: Option<i64>, // None = never opened from tray (D-25)
    pub pinned: bool,
    pub pin_order: Option<i64>,
    pub notes: Option<String>,
    pub tags: Vec<String>,
    /// Display name override (06.2); None means use folder `name`.
    pub alias: Option<String>,
    /// Structural convert blocker persisted during index (linked worktree, layout, path conflicts).
    pub convert_block_reason: Option<String>,
}
