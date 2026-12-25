//! What the catalog has stored about its repos and the last syncs, for `workpot status`.

use crate::domain::Config;
use crate::domain::config::{ClonePolicy, RemoteSource};
use crate::error::Result;
use crate::infra::unattended::printable;
use crate::services::remote_catalog::{CLONED_EXISTS, LastRun, last_run};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const RUN_OK: &str = "ok";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogStatus {
    pub repos: RepoCounts,
    /// The last local sync that has finished, if any.
    pub last_local_sync: Option<LocalSyncRun>,
    /// One for each configured remote source, in the order of the configuration.
    pub last_remote_syncs: Vec<RemoteSyncRun>,
    pub failed_clones: Vec<FailedClone>,
}

/// A repo of a remote source that the last sync should have cloned and could not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedClone {
    /// Name of the remote source.
    pub remote: String,
    pub full_path: String,
    pub reason: String,
}

/// Git state as the last refresh has found it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoCounts {
    pub repos: u32,
    /// With uncommitted changes.
    pub dirty: u32,
    /// With commits that the upstream does not have.
    pub ahead: u32,
    /// Without commits that the upstream has.
    pub behind: u32,
    pub git_errors: Vec<RepoGitError>,
}

/// A repo whose git state could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoGitError {
    pub path: String,
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncResult {
    Ok,
    Error,
}

impl SyncResult {
    fn from_stored(status: &str) -> Self {
        if status == RUN_OK {
            Self::Ok
        } else {
            Self::Error
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalSyncRun {
    pub status: SyncResult,
    pub started_at: i64,
    pub finished_at: i64,
    /// Why it failed.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSyncRun {
    /// Name of the remote source.
    pub remote: String,
    /// `None` before the first sync.
    pub status: Option<SyncResult>,
    pub finished_at: Option<i64>,
    /// Why it failed.
    pub error: Option<String>,
}

pub(crate) fn read(conn: &Connection, config: &Config) -> Result<CatalogStatus> {
    // One state of the catalog for all queries, whatever a sync saves in between.
    let snapshot = conn.unchecked_transaction()?;
    Ok(CatalogStatus {
        repos: count_repos(&snapshot)?,
        last_local_sync: last_local_sync(&snapshot)?,
        last_remote_syncs: config
            .remotes
            .iter()
            .map(|source| last_remote_sync(&snapshot, &source.name))
            .collect::<Result<_>>()?,
        failed_clones: failed_clones(&snapshot, config)?,
    })
}

/// Only of sources that still clone by themselves, and not of repos that got here another way.
fn failed_clones(conn: &Connection, config: &Config) -> Result<Vec<FailedClone>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT r.source_id, r.full_path, r.clone_error FROM remote_repos AS r
         WHERE r.source_id = ?1 AND r.state = 'present' AND r.clone_error IS NOT NULL
           AND NOT {CLONED_EXISTS}
         ORDER BY r.full_path"
    ))?;
    let clones_itself = |source: &&RemoteSource| source.clone_policy == ClonePolicy::Auto;
    let mut failed = Vec::new();
    for source in config.remotes.iter().filter(clones_itself) {
        let rows = stmt.query_map(params![source.name], |row| {
            Ok(FailedClone {
                remote: row.get(0)?,
                full_path: row.get(1)?,
                reason: printable(&row.get::<_, String>(2)?),
            })
        })?;
        for row in rows {
            failed.push(row?);
        }
    }
    Ok(failed)
}

fn count_repos(conn: &Connection) -> Result<RepoCounts> {
    let git_errors = git_errors(conn)?;
    let counts = conn.query_row(
        "SELECT COUNT(*), COUNT(*) FILTER (WHERE is_dirty = 1),
                COUNT(*) FILTER (WHERE ahead > 0), COUNT(*) FILTER (WHERE behind > 0)
         FROM locations WHERE excluded = 0",
        [],
        |row| {
            Ok(RepoCounts {
                repos: row.get(0)?,
                dirty: row.get(1)?,
                ahead: row.get(2)?,
                behind: row.get(3)?,
                git_errors,
            })
        },
    )?;
    Ok(counts)
}

fn git_errors(conn: &Connection) -> Result<Vec<RepoGitError>> {
    let mut stmt = conn.prepare(
        "SELECT path, name, git_state_error FROM locations
         WHERE excluded = 0 AND git_state_error IS NOT NULL ORDER BY path",
    )?;
    let errors = stmt
        .query_map([], |row| {
            Ok(RepoGitError {
                path: row.get(0)?,
                name: row.get(1)?,
                message: printable(&row.get::<_, String>(2)?),
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    Ok(errors)
}

/// Passes over a run that has not finished: one that still runs, or that was interrupted.
fn last_local_sync(conn: &Connection) -> Result<Option<LocalSyncRun>> {
    let run = conn
        .query_row(
            "SELECT status, started_at, finished_at, message FROM local_catalog_sync_runs
             WHERE finished_at IS NOT NULL ORDER BY finished_at DESC, id DESC LIMIT 1",
            [],
            |row| {
                Ok(LocalSyncRun {
                    status: SyncResult::from_stored(&row.get::<_, String>(0)?),
                    started_at: row.get(1)?,
                    finished_at: row.get(2)?,
                    error: row.get::<_, Option<String>>(3)?.as_deref().map(printable),
                })
            },
        )
        .optional()?;
    Ok(run)
}

fn last_remote_sync(conn: &Connection, source: &str) -> Result<RemoteSyncRun> {
    let last = last_run(conn, source)?;
    Ok(RemoteSyncRun {
        remote: source.to_string(),
        status: last
            .as_ref()
            .map(|run| SyncResult::from_stored(&run.status)),
        finished_at: last.as_ref().and_then(|run| run.at),
        error: last
            .and_then(|LastRun { message, .. }| message)
            .as_deref()
            .map(printable),
    })
}
