//! Parameters and results of the methods. A result that is not listed here is a type of
//! `workpot-core`, named beside its [`method`](super::method).
//!
//! No `#[serde(flatten)]` in parameters: serde would first copy all of them into a generic tree,
//! which takes far more memory than the request.

use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;
use workpot_core::RepoRecord;
use workpot_core::services::remote_catalog::{RemoteRepoRecord, RemoteSourceStatus};
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::ConvertTarget;

/// The service has another working directory than its clients, so a relative path would silently
/// name something else.
fn absolute_path<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    let path = PathBuf::deserialize(deserializer)?;
    if path.is_absolute() {
        Ok(path)
    } else {
        Err(D::Error::custom(format!(
            "path must be absolute: {}",
            path.display()
        )))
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
    pub tag: String,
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
