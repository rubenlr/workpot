//! Manage `[[remotes]]` sources in config.toml (add / set / remove).

use crate::AppState;
use crate::domain::config::{ClonePolicy, GitProtocol, RemoteSource};
use crate::error::{Result, WorkpotError};
use crate::services::remote_catalog_store::purge_source;
use serde::{Deserialize, Deserializer, Serialize};
use std::path::PathBuf;

/// Partial update of a source; `None` leaves the field unchanged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RemotePatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_policy: Option<ClonePolicy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prune_removed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_archived: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clone_root: Option<PathBuf>,
    /// `Some(None)` clears the override (use the CLI's `git_protocol`); `null` in JSON.
    #[serde(
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub protocol: Option<Option<GitProtocol>>,
}

/// Tell `null` from a missing field, which serde reads as the same by default.
fn present_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Option<GitProtocol>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

pub(crate) fn add_remote(state: &AppState, source: RemoteSource) -> Result<()> {
    state.update_config(|config| {
        let remotes = &mut config.remotes;
        if remotes.iter().any(|r| r.name == source.name) {
            return Err(WorkpotError::InvalidInput(format!(
                "remote source {:?} already exists",
                source.name
            )));
        }
        remotes.push(source.clone());
        Ok(())
    })
}

pub(crate) fn set_remote(state: &AppState, name: &str, patch: RemotePatch) -> Result<()> {
    state.update_config(|config| {
        let remotes = &mut config.remotes;
        let source = remotes
            .iter_mut()
            .find(|r| r.name == name)
            .ok_or_else(|| WorkpotError::NotFound(format!("remote source {name:?}")))?;
        if let Some(policy) = patch.clone_policy {
            source.clone_policy = policy;
        }
        if let Some(prune) = patch.prune_removed {
            source.prune_removed = prune;
        }
        if let Some(include) = patch.include_archived {
            source.include_archived = include;
        }
        if let Some(root) = &patch.clone_root {
            source.clone_root.clone_from(root);
        }
        if let Some(protocol) = patch.protocol {
            source.protocol = protocol;
        }
        Ok(())
    })
}

/// Remove a source and its index. Existing local clones stay on disk and in the catalog as
/// ordinary repos.
pub(crate) fn remove_remote(state: &AppState, name: &str) -> Result<()> {
    state.update_config(|config| {
        let remotes = &mut config.remotes;
        let before = remotes.len();
        remotes.retain(|r| r.name != name);
        if remotes.len() == before {
            return Err(WorkpotError::NotFound(format!("remote source {name:?}")));
        }
        Ok(())
    })?;
    state.with_write_connection(|conn| purge_source(conn, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_tells_a_cleared_protocol_from_an_unchanged_one() {
        for (patch, json) in [
            (RemotePatch::default(), "{}"),
            (
                RemotePatch {
                    protocol: Some(None),
                    ..RemotePatch::default()
                },
                r#"{"protocol":null}"#,
            ),
            (
                RemotePatch {
                    protocol: Some(Some(GitProtocol::Ssh)),
                    prune_removed: Some(true),
                    ..RemotePatch::default()
                },
                r#"{"prune_removed":true,"protocol":"ssh"}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&patch).expect("serialize"), json);
            let read: RemotePatch = serde_json::from_str(json).expect("deserialize");
            assert_eq!(read, patch);
        }
    }
}
