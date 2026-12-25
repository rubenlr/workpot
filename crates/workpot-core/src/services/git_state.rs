use crate::domain::GitState;
use crate::error::Result;
use crate::infra::git::resolve_git_common_dir;
use crate::infra::repo_turn::RepoTurn;
use rayon::prelude::*;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Summary returned after batch git refresh (tray background refresh).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GitRefreshSummary {
    pub refreshed: u32,
    pub errors: u32,
    pub any_dirty: bool,
}

/// Result of a single-repo git refresh, returned from batch refresh_all.
pub struct GitRefreshResult {
    pub path: String,
    pub state: GitState,
    /// Why the remotes could not be fetched. `state` is then the one of the last fetch.
    pub fetch_error: Option<String>,
}

pub(crate) fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Hard failure from `refresh_git_state` `Err` path — no git fields, only error message.
pub fn is_hard_refresh_failure(state: &GitState) -> bool {
    state.error.is_some() && state.branch.is_none() && state.is_dirty.is_none()
}

/// Update only error + timestamp; preserve prior branch/dirty/ahead/behind (CR-01).
pub fn persist_git_state_error_only(conn: &Connection, path_key: &str, error: &str) -> Result<()> {
    conn.execute(
        "UPDATE locations SET git_state_error=?1, git_refreshed_at=?2 WHERE path=?3",
        params![error, unix_now_secs(), path_key],
    )?;
    Ok(())
}

/// Write git state fields back to the locations row for `path_key`. Returns whether there is one.
pub fn persist_git_state(conn: &Connection, path_key: &str, state: &GitState) -> Result<bool> {
    let updated = conn.execute(
        "UPDATE locations SET branch=?1, head_commit=?2, is_dirty=?3, ahead=?4, behind=?5,
                          git_refreshed_at=?6, git_state_error=?7
         WHERE path=?8",
        params![
            state.branch,
            state.head_commit,
            state.is_dirty.map(i64::from),
            state.ahead,
            state.behind,
            unix_now_secs(),
            state.error,
            path_key,
        ],
    )?;
    Ok(updated > 0)
}

/// As [`persist_git_state`], but keeps what is known about a repo that cannot be read at all.
pub(crate) fn persist_readable_state(
    conn: &Connection,
    path_key: &str,
    state: &GitState,
) -> Result<()> {
    if is_hard_refresh_failure(state) {
        let error = state.error.as_deref().unwrap_or("unknown");
        persist_git_state_error_only(conn, path_key, error)
    } else {
        persist_git_state(conn, path_key, state).map(|_| ())
    }
}

/// Refresh git state from `query_path` and persist under the catalog `persist_path` key.
pub fn refresh_and_persist_catalog_entry(
    conn: &Connection,
    persist_path: &Path,
    query_path: &Path,
) -> Result<GitState> {
    let path_key = crate::services::catalog::repo_path_key(conn, persist_path)?;
    let state = refresh_git_state(query_path)?;
    persist_git_state(conn, &path_key, &state)?;
    Ok(state)
}

/// Refresh git state for a single repo and persist the result to SQLite.
pub fn refresh_and_persist(conn: &Connection, path: &Path) -> Result<GitState> {
    let path_key = path
        .canonicalize()
        .map_err(|_| crate::error::WorkpotError::GitUnavailable(path.to_path_buf()))?
        .display()
        .to_string();
    let state = refresh_git_state(path)?;
    persist_git_state(conn, &path_key, &state)?;
    Ok(state)
}

/// Public API: refresh git state for a single repository at `path`.
///
/// Canonicalizes path before delegating to infra (T-03-04 path traversal mitigation).
/// This is the per-repo API for Phase 4 tray (D-18).
pub fn refresh_git_state(path: &Path) -> Result<GitState> {
    // T-03-04: canonicalize path before passing to Repository::open
    let canonical = path
        .canonicalize()
        .map_err(|_| crate::error::WorkpotError::GitUnavailable(path.to_path_buf()))?;
    crate::infra::git::open_and_query(&canonical)
}

/// As [`refresh_git_state`], with a failure as [`GitState::error`].
pub(crate) fn state_or_error(path: &Path) -> GitState {
    refresh_git_state(path).unwrap_or_else(|e| {
        log::debug!("git refresh {}: error {e}", path.display());
        GitState {
            branch: None,
            head_commit: None,
            is_dirty: None,
            ahead: None,
            behind: None,
            error: Some(e.to_string()),
        }
    })
}

/// Refresh git state for all provided paths in parallel using rayon.
///
/// Never aborts on individual failure — embeds error string in GitState.error (D-16).
/// Each rayon thread opens its own Repository via open_and_query (Repository is Send not Sync).
/// When `fetch_cmd` is non-empty, runs [`crate::services::fetch_repo::fetch_repo`] before query.
///
/// Reads no state before the last fetch has ended. What a fetch or a pull has changed meanwhile
/// would otherwise be overwritten with an older state when the results are saved.
pub fn refresh_all(paths: Vec<PathBuf>, fetch_cmd: &str) -> Vec<GitRefreshResult> {
    refresh_all_while(paths, fetch_cmd, &|| true)
}

/// As [`refresh_all`], but ends the running fetches and looks at no more repos when it is not
/// `wanted` any more. Those are missing in the results.
pub(crate) fn refresh_all_while(
    paths: Vec<PathBuf>,
    fetch_cmd: &str,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Vec<GitRefreshResult> {
    let repo_count = paths.len();
    let batch_started = std::time::Instant::now();
    log::debug!("git refresh_all: batch start repos={repo_count}");
    let mut fetch_errors = fetch_each_repo(&paths, fetch_cmd, wanted);
    let results: Vec<GitRefreshResult> = paths
        .into_iter()
        .map(|path| {
            let fetch_error = fetch_errors.remove(&path);
            (path, fetch_error)
        })
        .collect::<Vec<_>>()
        .into_par_iter()
        .filter(|_| wanted())
        .map(|(path, fetch_error)| {
            let path_key = path.display().to_string();
            let repo_started = std::time::Instant::now();
            let state = state_or_error(&path);
            log::debug!(
                "git refresh {path_key}: elapsed_ms={}",
                repo_started.elapsed().as_millis()
            );
            GitRefreshResult {
                path: path_key,
                state,
                fetch_error,
            }
        })
        .collect();
    log::debug!(
        "git refresh_all: batch complete repos={repo_count} elapsed_ms={}",
        batch_started.elapsed().as_millis()
    );
    results
}

/// Fetch once for all worktrees of a repo. Returns why it failed, by the path it was tried in.
fn fetch_each_repo(
    paths: &[PathBuf],
    fetch_cmd: &str,
    wanted: &(dyn Fn() -> bool + Sync),
) -> HashMap<PathBuf, String> {
    if fetch_cmd.trim().is_empty() {
        return HashMap::new();
    }
    let mut repos = BTreeMap::new();
    for path in paths {
        // Fails for a folder that is missing or broken; fetching there says why.
        let shared = resolve_git_common_dir(path).unwrap_or_else(|_| path.clone());
        repos.entry(shared).or_insert(path);
    }
    repos
        .into_values()
        .par_bridge()
        .filter(|_| wanted())
        .filter_map(|path| {
            let error = fetch_unless_busy(path, fetch_cmd, wanted).err()?;
            log::warn!("git fetch before refresh {}: {error}", path.display());
            Some((path.clone(), error))
        })
        .collect()
}

/// Passes over a repo that is just pulled, pushed, switched or converted: waiting for that would
/// hold up the whole sync. The next sync fetches it.
fn fetch_unless_busy(
    path: &Path,
    fetch_cmd: &str,
    wanted: &dyn Fn() -> bool,
) -> std::result::Result<(), String> {
    let Some(_turn) = RepoTurn::take_if_free(path) else {
        log::info!("not fetching {}, which is busy", path.display());
        return Ok(());
    };
    crate::services::fetch_repo::fetch_while_wanted(path, fetch_cmd, wanted)
}

#[cfg(test)]
mod tests {
    use super::{is_hard_refresh_failure, refresh_all_while};
    use crate::domain::GitState;
    use std::path::PathBuf;

    #[test]
    fn repos_are_not_looked_at_for_nobody() {
        let missing = || vec![PathBuf::from("/missing")];
        assert_eq!(refresh_all_while(missing(), "", &|| true).len(), 1);
        assert_eq!(refresh_all_while(missing(), "", &|| false).len(), 0);
    }

    #[test]
    fn hard_failure_when_error_without_git_fields() {
        let state = GitState {
            branch: None,
            head_commit: None,
            is_dirty: None,
            ahead: None,
            behind: None,
            error: Some("git unavailable".to_string()),
        };
        assert!(is_hard_refresh_failure(&state));
    }

    #[test]
    fn not_hard_failure_when_branch_present_with_error() {
        let state = GitState {
            branch: Some("main".to_string()),
            head_commit: None,
            is_dirty: Some(true),
            ahead: None,
            behind: None,
            error: Some("stale".to_string()),
        };
        assert!(!is_hard_refresh_failure(&state));
    }

    #[test]
    fn not_hard_failure_on_success() {
        let state = GitState {
            branch: Some("main".to_string()),
            head_commit: None,
            is_dirty: Some(false),
            ahead: Some(0),
            behind: Some(0),
            error: None,
        };
        assert!(!is_hard_refresh_failure(&state));
    }
}
