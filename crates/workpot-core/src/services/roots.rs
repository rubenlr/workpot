use crate::AppState;
use crate::error::{Result, WorkpotError};
use crate::services::local_catalog_sync::LocalCatalogSyncSummary;
use crate::services::{catalog, paths};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

/// Returns the summary of the sync that fills the catalog from the new root.
pub fn add_root(state: &AppState, path: &Path) -> Result<LocalCatalogSyncSummary> {
    let canonical = canonicalize_watch_root(path)?;

    state.update_config(|config| {
        if config
            .watch_roots
            .iter()
            .any(|r| roots_equal(r, &canonical))
        {
            return Err(WorkpotError::WatchRootAlreadyExists(
                canonical.display().to_string(),
            ));
        }
        if config.watch_roots.len() >= config.limits.max_watch_roots as usize {
            return Err(WorkpotError::LimitsExceeded(format!(
                "watch root count would exceed max_watch_roots {}",
                config.limits.max_watch_roots
            )));
        }
        config.watch_roots.push(canonical.clone());
        Ok(())
    })?;

    state.run_local_catalog_sync().or_else(|e| {
        // By value: another root may have been added while the sync ran.
        state.update_config(|config| {
            config.watch_roots.retain(|root| *root != canonical);
            Ok(())
        })?;
        prune_scan_repos_under_root(state, &canonical)?;
        Err(e)
    })
}

pub fn list_roots(state: &AppState) -> Vec<PathBuf> {
    state
        .config()
        .map(|config| config.watch_roots.clone())
        .unwrap_or_default()
}

/// Also removes a root whose folder is gone.
pub fn remove_root(state: &AppState, path: &Path, skip_prune: bool) -> Result<()> {
    let is_configured = list_roots(state).iter().any(|root| root == path);
    let canonical = match canonicalize_watch_root(path) {
        Err(_) if is_configured => path.to_path_buf(),
        result => result?,
    };
    let (position, removed) = state.update_config(|config| {
        let position = config
            .watch_roots
            .iter()
            .position(|r| roots_equal(r, &canonical))
            .ok_or_else(|| WorkpotError::WatchRootNotFound(canonical.display().to_string()))?;
        Ok((position, config.watch_roots.remove(position)))
    })?;

    if skip_prune {
        return Ok(());
    }
    if let Err(e) = prune_scan_repos_under_root(state, &canonical) {
        state.update_config(|config| {
            let position = position.min(config.watch_roots.len());
            config.watch_roots.insert(position, removed);
            Ok(())
        })?;
        return Err(e);
    }
    Ok(())
}

/// Reload config from disk (D-19).
pub fn reload_config(state: &AppState) -> Result<()> {
    let config = crate::load_config(state.config_path())?;
    *state.config_mut()? = config;
    Ok(())
}

/// Call it when `root` is no longer in the configuration.
fn prune_scan_repos_under_root(state: &AppState, root: &Path) -> Result<u32> {
    let remaining_roots = state.config()?.watch_roots.clone();
    state.with_write_connection(|conn| {
        prune_scan_repos_under_root_conn(conn, root, &remaining_roots)
    })
}

/// Delete the scan-sourced repos that only `root` accounts for (D-21): those under it, and linked
/// worktrees elsewhere whose bare repo is under it. Prefix match in Rust only.
fn prune_scan_repos_under_root_conn(
    conn: &Connection,
    root: &Path,
    remaining_roots: &[PathBuf],
) -> Result<u32> {
    let mut removed = 0u32;
    for repo in catalog::list_scanned_repos(conn)? {
        // The scan finds a repo by its own path or by that of its bare repo.
        let is_found_under = |root: &Path| {
            [Some(&repo.path_key), repo.bare_repo.as_ref()]
                .into_iter()
                .flatten()
                .any(|path| paths::path_under_root(Path::new(path), root))
        };
        if is_found_under(root) && !remaining_roots.iter().any(|r| is_found_under(r)) {
            conn.execute(
                "DELETE FROM locations WHERE path = ?1",
                params![repo.path_key],
            )?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn canonicalize_watch_root(path: &Path) -> Result<PathBuf> {
    if !path.exists() {
        return Err(WorkpotError::InvalidPath(format!(
            "path does not exist: {}",
            path.display()
        )));
    }
    if !path.is_dir() {
        return Err(WorkpotError::InvalidPath(format!(
            "not a directory: {}",
            path.display()
        )));
    }
    path.canonicalize()
        .map_err(|e| WorkpotError::InvalidPath(format!("{}: {e}", path.display())))
}

fn roots_equal(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(ac), Ok(bc)) => ac == bc,
        _ => a == b,
    }
}
