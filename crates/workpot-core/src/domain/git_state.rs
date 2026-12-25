use serde::{Deserialize, Serialize};

/// Per-repo git state snapshot. All fields are Option to encode:
///   branch=None  → detached HEAD short OID stored as String (or unborn branch)
///   head_commit=None → no commit yet
///   is_dirty=None → bare repo (D-13)
///   ahead=None, behind=None → no upstream configured (D-04)
///   error=Some  → git2 open/query failed (D-09, D-16)
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitState {
    pub branch: Option<String>,
    /// Full id of the commit that is checked out.
    #[serde(default)]
    pub head_commit: Option<String>,
    pub is_dirty: Option<bool>,
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub error: Option<String>,
}
