use crate::domain::Config;
use crate::error::Result;
use crate::infra::db::DbPool;
use crate::infra::remote_provider::RemoteApi;
use crate::services::local_catalog_sync::{self, LocalCatalogSyncSummary};
use crate::services::remote_catalog_store::purge_unconfigured_sources;
use crate::services::remote_catalog_sync::{self, RemoteSourceError, RemoteSyncSummary};
use serde::{Deserialize, Serialize};

/// Reads the configuration as it is now. Syncs take minutes, so they work on a copy and ask
/// again before they write something that a changed configuration no longer allows.
pub(crate) type CurrentConfig<'a> = &'a dyn Fn() -> Result<Config>;

/// Result of the full sync orchestrator: remote catalog index, then local catalog sync.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FullSyncSummary {
    pub local: LocalCatalogSyncSummary,
    pub remote: RemoteSyncSummary,
}

/// Full sync orchestrator.
///
/// Remote catalog first (so fresh clones are picked up by the local pass), then local catalog
/// sync. Remote failures are soft: they land in `remote.source_errors` and never block the
/// local pass. `force_remote` bypasses the remote TTL.
pub(crate) fn run_full(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    api: &dyn RemoteApi,
    force_remote: bool,
) -> Result<FullSyncSummary> {
    let remote = run_remote(pool, current_config, api, force_remote)?;
    let local = local_catalog_sync::run_phased(pool, current_config)?;
    Ok(FullSyncSummary { local, remote })
}

/// Remote catalog pass only. Fails only without a readable configuration; other errors are
/// folded into the summary.
pub(crate) fn run_remote(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    api: &dyn RemoteApi,
    force: bool,
) -> Result<RemoteSyncSummary> {
    let config = current_config()?;
    if config.remotes.is_empty() {
        return Ok(RemoteSyncSummary::default());
    }
    let summary = index_remotes(pool, &config, api, force);
    if let Err(e) = purge_sources_removed_meanwhile(pool, current_config) {
        log::warn!("remote sync: failed to purge sources that were removed meanwhile: {e}");
    }
    Ok(summary)
}

/// `remotes remove` purges the index of a source, and a running sync may have filled it again.
fn purge_sources_removed_meanwhile(pool: &DbPool, current_config: CurrentConfig<'_>) -> Result<()> {
    pool.with_write(|conn| purge_unconfigured_sources(conn, &current_config()?))
}

fn index_remotes(
    pool: &DbPool,
    config: &Config,
    api: &dyn RemoteApi,
    force: bool,
) -> RemoteSyncSummary {
    match remote_catalog_sync::run_remote_sync(pool, config, api, force) {
        Ok(summary) => summary,
        Err(e) => {
            log::warn!("remote catalog sync failed: {e}");
            RemoteSyncSummary {
                sources: u32::try_from(config.remotes.len()).unwrap_or(u32::MAX),
                errors: 1,
                source_errors: vec![RemoteSourceError {
                    source: "*".to_string(),
                    message: e.to_string(),
                }],
                ..RemoteSyncSummary::default()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::config::{GitProtocol, RemoteSource};
    use crate::infra::remote_provider::{RemoteError, RemoteRepoInfo};
    use crate::infra::store::open_pool;
    use std::cell::Cell;

    struct OneRepo;

    impl RemoteApi for OneRepo {
        fn list_repos(
            &self,
            _: &RemoteSource,
        ) -> std::result::Result<Vec<RemoteRepoInfo>, RemoteError> {
            Ok(vec![RemoteRepoInfo {
                full_path: "acme/api".into(),
                name: "api".into(),
                web_url: None,
                ssh_url: None,
                https_url: Some("https://git.example.com/acme/api.git".into()),
                default_branch: None,
                archived: false,
                description: None,
            }])
        }

        fn repo_exists(&self, _: &RemoteSource, _: &str) -> std::result::Result<bool, RemoteError> {
            Ok(true)
        }

        fn cli_git_protocol(&self, _: &RemoteSource) -> Option<GitProtocol> {
            None
        }
    }

    #[test]
    fn source_removed_during_its_sync_leaves_no_index() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = open_pool(&dir.path().join("workpot.db")).expect("pool");
        let with_source: Config = toml::from_str(&format!(
            "[[remotes]]\nname = \"acme\"\nprovider = \"github\"\npath = \"acme\"\nclone_root = \"{}\"\n",
            dir.path().join("clones").display()
        ))
        .expect("config");
        let indexed_after = |finally: &Config| -> i64 {
            let first_call = Cell::new(true);
            let current_config = || {
                Ok(if first_call.replace(false) {
                    &with_source
                } else {
                    finally
                }
                .clone())
            };
            let summary = run_remote(&pool, &current_config, &OneRepo, true).expect("sync");
            assert_eq!(summary.indexed, 1, "{summary:?}");
            pool.with_read(|conn| {
                Ok(conn.query_row("SELECT COUNT(*) FROM remote_repos", [], |row| row.get(0))?)
            })
            .expect("count")
        };

        assert_eq!(indexed_after(&with_source), 1);
        assert_eq!(indexed_after(&Config::default()), 0);
    }
}
