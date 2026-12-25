use crate::domain::{
    AttachResult, Config, MergeAction, ProjectSnapshot, RemoteRef, SOURCE_MANUAL, SOURCE_SCAN,
    attach_location, merge_overlapping_projects, normalize_remote_url,
};
use crate::error::{Result, WorkpotError};
use crate::infra::db::DbPool;
use crate::infra::git::{self, BranchRef, WorktreeHead, resolve_git_common_dir};
use crate::services::sync::CurrentConfig;
use crate::services::{catalog, discovery, git_state, paths};
use globset::GlobSet;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// `local_catalog_sync_changes.action` values.
const ACTION_ADDED: &str = "added";
const ACTION_REMOVED: &str = "removed";
const ACTION_SKIPPED: &str = "skipped";

/// Name given to a project when its folder name cannot be read.
const DEFAULT_PROJECT_NAME: &str = "project";

/// `project_remotes.role` values.
const ROLE_ROOT: &str = "root";
const ROLE_FORK: &str = "fork";
/// Git remote name that marks a project's root remote as reached through a fork's upstream.
const UPSTREAM_REMOTE_NAME: &str = "upstream";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalCatalogSyncSummary {
    pub added: u32,
    pub removed: u32,
    pub skipped: u32,
    pub git_refreshed: u32,
    pub git_errors: u32,
    /// What went wrong without stopping the sync, for the user to read.
    #[serde(default)]
    pub warnings: Vec<String>,
}

#[derive(Debug)]
struct ChangeEntry {
    path: String,
    action: &'static str,
}

/// Discovery output for phased local catalog sync (filesystem scan + read-only catalog queries).
#[derive(Debug)]
pub struct DiscoveryPlan {
    started_at: i64,
    upserts: Vec<(PathBuf, String)>,
    pub removes: Vec<String>,
    pre_skipped: u32,
    changelog: Vec<ChangeEntry>,
    pub scan_candidate_count: usize,
    warnings: Vec<String>,
}

/// A run whose discovery is merged and that goes on with the git state.
#[derive(Debug)]
pub struct MergedRun {
    /// Its row in `local_catalog_sync_runs`. The tray may sync at the same time and has its own.
    run_id: i64,
    pub summary: LocalCatalogSyncSummary,
}

/// What the watch roots hold on disk.
struct DiskScan {
    started_at: i64,
    /// The configured roots that could be read.
    watch_roots: Vec<PathBuf>,
    seen_paths: HashSet<String>,
    scan_candidate_count: usize,
    upserts: Vec<(PathBuf, String)>,
    pre_skipped: u32,
    changelog: Vec<ChangeEntry>,
    warnings: Vec<String>,
}

/// What has started a sync. Decides which repos leave the catalog, with their pin, tags and notes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trigger {
    /// Everything that is gone leaves.
    User,
    /// Nobody can ask the user, so repos added by hand stay when their folder is missing. It may be
    /// on a drive that is not connected.
    Timer,
    /// The user looks at the catalog and has not asked for a sync. Repos stay when no watch root
    /// accounts for them any more, because an edit of a moment ago may be a mistake.
    Look,
}

/// Phase 1: scan watch roots and plan catalog changes (read connection only).
pub fn discover_phase(conn: &Connection, config: &Config) -> Result<DiscoveryPlan> {
    plan_changes(conn, config, scan_disk(config)?, Trigger::User)
}

/// Walks whole directory trees, so it runs without a database lock.
fn scan_disk(config: &Config) -> Result<DiskScan> {
    let started_at = git_state::unix_now_secs();
    let exclude_set = discovery::build_exclude_set(config)?;
    let mut warnings = Vec::new();
    let watch_roots = canonical_watch_roots(config, &mut warnings);

    let (scan_candidates, seen_paths) = scan_watch_roots(&watch_roots, &exclude_set)?;
    let scan_candidate_count = scan_candidates.len();
    let (upserts, pre_skipped, changelog) = resolve_scan_candidates(scan_candidates, &mut warnings);
    Ok(DiskScan {
        started_at,
        watch_roots,
        seen_paths,
        scan_candidate_count,
        upserts,
        pre_skipped,
        changelog,
        warnings,
    })
}

/// Compare the scan with the catalog.
fn plan_changes(
    conn: &Connection,
    config: &Config,
    scan: DiskScan,
    trigger: Trigger,
) -> Result<DiscoveryPlan> {
    let DiskScan {
        started_at,
        watch_roots,
        seen_paths,
        scan_candidate_count,
        upserts,
        pre_skipped,
        changelog,
        warnings,
    } = scan;
    let configured_roots = &config.watch_roots;

    let mut removes = collect_stale_scan_paths(conn, configured_roots, &watch_roots, &seen_paths)?;
    if trigger != Trigger::Look {
        removes.extend(collect_orphan_scan_paths(
            conn,
            configured_roots,
            &watch_roots,
            &seen_paths,
        )?);
    }
    // Below a root that cannot be read everything looks missing, as when a volume is not mounted.
    let missing = catalog::missing_repo_paths(conn)?;
    removes.extend(missing.into_iter().filter(|path_key| {
        !is_under_skipped_root(Path::new(path_key), configured_roots, &watch_roots)
    }));
    validate_manual_outside_roots(conn, configured_roots, &mut removes)?;
    if trigger == Trigger::Timer {
        let manual: HashSet<String> = scan_paths_by_source(conn, SOURCE_MANUAL)?
            .into_iter()
            .collect();
        removes.retain(|path_key| !manual.contains(path_key) || Path::new(path_key).exists());
    }
    removes.sort();
    removes.dedup();

    log::debug!(
        "local catalog sync discovery: scan_candidates={} upserts={} removes={}",
        scan_candidate_count,
        upserts.len(),
        removes.len()
    );

    Ok(DiscoveryPlan {
        started_at,
        upserts,
        removes,
        pre_skipped,
        changelog,
        scan_candidate_count,
        warnings,
    })
}

/// Scan every watch root; returns the de-duplicated candidates plus their path keys.
fn scan_watch_roots(
    roots: &[PathBuf],
    exclude_set: &GlobSet,
) -> Result<(Vec<PathBuf>, HashSet<String>)> {
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut scan_candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        for path in discovery::scan_root(root, exclude_set)? {
            if seen_paths.insert(path.display().to_string()) {
                scan_candidates.push(path);
            }
        }
    }
    Ok((scan_candidates, seen_paths))
}

/// Resolve each candidate's git common dir. Returns `(upserts, skipped count, changelog)`;
/// candidates git cannot resolve are skipped and noted in the changelog.
fn resolve_scan_candidates(
    candidates: Vec<PathBuf>,
    warnings: &mut Vec<String>,
) -> (Vec<(PathBuf, String)>, u32, Vec<ChangeEntry>) {
    let mut upserts: Vec<(PathBuf, String)> = Vec::new();
    let mut pre_skipped = 0u32;
    let mut changelog: Vec<ChangeEntry> = Vec::new();
    for path in candidates {
        let path_key = path.display().to_string();
        match try_resolve_git_common_dir(&path, &path_key, warnings) {
            Some(common) => upserts.push((path, common)),
            None => {
                pre_skipped += 1;
                changelog.push(ChangeEntry {
                    path: path_key,
                    action: ACTION_SKIPPED,
                });
            }
        }
    }
    (upserts, pre_skipped, changelog)
}

/// Phase 2: merge discovery plan into the catalog (write connection, one transaction).
pub fn merge_catalog_phase(
    conn: &Connection,
    config: &Config,
    plan: DiscoveryPlan,
) -> Result<MergedRun> {
    ensure_within_repo_cap(conn, &plan, config.limits.max_repos)?;

    let mut summary = LocalCatalogSyncSummary {
        skipped: plan.pre_skipped,
        warnings: plan.warnings,
        ..LocalCatalogSyncSummary::default()
    };

    let mut changelog = plan.changelog;

    let tx = conn.unchecked_transaction()?;
    let run_id = insert_sync_run(&tx, plan.started_at)?;

    summary.skipped += backfill_empty_git_common_dir(&tx, &mut changelog, &mut summary.warnings)?;
    apply_upserts(&tx, &plan.upserts, &mut summary, &mut changelog)?;
    apply_removes(&tx, &plan.removes, &mut summary, &mut changelog)?;

    // Attach locations → projects, then merge overlapping remote sets.
    sync_project_identity(&tx)?;

    persist_changelog(&tx, run_id, &changelog)?;
    record_merge_counts(&tx, run_id, &summary)?;
    tx.commit()?;
    Ok(MergedRun { run_id, summary })
}

/// Reject a plan whose result would exceed `max_repos`, after recording an audit row.
fn ensure_within_repo_cap(conn: &Connection, plan: &DiscoveryPlan, max_repos: u32) -> Result<()> {
    let projected = projected_repo_count(conn, &plan.removes, &plan.upserts)?;
    if projected <= i64::from(max_repos) {
        return Ok(());
    }
    let projected_u32 = u32::try_from(projected).unwrap_or(u32::MAX);
    if let Err(e) = record_cap_exceeded_run(conn, plan.started_at, projected, max_repos) {
        log::warn!("failed to record cap-exceeded audit row: {e}");
    }
    Err(WorkpotError::LocalCatalogSyncCapExceeded {
        projected: projected_u32,
        max: max_repos,
    })
}

fn apply_upserts(
    tx: &Transaction<'_>,
    upserts: &[(PathBuf, String)],
    summary: &mut LocalCatalogSyncSummary,
    changelog: &mut Vec<ChangeEntry>,
) -> Result<()> {
    for (path, git_common_dir) in upserts {
        if catalog::upsert_scan(tx, path, git_common_dir)? {
            summary.added += 1;
            changelog.push(ChangeEntry {
                path: path.display().to_string(),
                action: ACTION_ADDED,
            });
        }
    }
    Ok(())
}

fn apply_removes(
    tx: &Transaction<'_>,
    removes: &[String],
    summary: &mut LocalCatalogSyncSummary,
    changelog: &mut Vec<ChangeEntry>,
) -> Result<()> {
    for path_key in removes {
        let deleted = tx.execute("DELETE FROM locations WHERE path = ?1", params![path_key])?;
        if deleted > 0 {
            summary.removed += 1;
            changelog.push(ChangeEntry {
                path: path_key.clone(),
                action: ACTION_REMOVED,
            });
        }
    }
    Ok(())
}

fn persist_changelog(tx: &Transaction<'_>, run_id: i64, changelog: &[ChangeEntry]) -> Result<()> {
    for entry in changelog {
        tx.execute(
            "INSERT INTO local_catalog_sync_changes (run_id, path, action) VALUES (?1, ?2, ?3)",
            params![run_id, entry.path, entry.action],
        )?;
    }
    Ok(())
}

/// Phase 3 prep: paths for git refresh (read connection).
pub(crate) fn local_catalog_git_paths(conn: &Connection) -> Result<Vec<PathBuf>> {
    let mut stmt = conn.prepare("SELECT path FROM locations WHERE excluded = 0")?;
    Ok(stmt
        .query_map([], |row| row.get::<_, String>(0))?
        .filter_map(|r| r.ok())
        .map(PathBuf::from)
        .collect())
}

/// Phase 4: persist rayon git refresh results (write connection, one transaction).
pub fn persist_local_catalog_git_phase(
    conn: &Connection,
    config: &Config,
    summary: &mut LocalCatalogSyncSummary,
    git_results: Vec<git_state::GitRefreshResult>,
) -> Result<()> {
    for r in &git_results {
        summary.warnings.extend(r.fetch_error.clone());
        if r.state.error.is_some() {
            summary.git_errors += 1;
        } else {
            summary.git_refreshed += 1;
        }
    }

    let git_tx = conn.unchecked_transaction()?;
    update_git_columns(&git_tx, &git_results, summary)?;
    crate::services::repo_convert::persist_all_structural_preflight(&git_tx, config)?;
    // Replace worktrees/branches after fetch+HEAD query; prune empty projects.
    persist_location_git_graph(&git_tx)?;
    prune_empty_projects(&git_tx)?;
    if let Err(e) = git_tx.commit() {
        log::warn!("git refresh commit failed after successful local catalog sync merge: {e}");
        summary.git_errors = summary.git_errors.saturating_add(summary.git_refreshed);
        summary.git_refreshed = 0;
    }
    Ok(())
}

/// Write each refresh result to its `locations` row; a result whose row vanished is moved from
/// the refreshed tally to the error tally.
fn update_git_columns(
    tx: &Transaction<'_>,
    git_results: &[git_state::GitRefreshResult],
    summary: &mut LocalCatalogSyncSummary,
) -> Result<()> {
    for r in git_results {
        if !git_state::persist_git_state(tx, &r.path, &r.state)? {
            log::warn!("git refresh: no repo row matched path {}", r.path);
            if r.state.error.is_none() {
                summary.git_refreshed = summary.git_refreshed.saturating_sub(1);
                summary.git_errors += 1;
            }
        }
    }
    Ok(())
}

/// Phased local catalog sync: release locks between discovery, merge, git refresh, and persist.
pub(crate) fn run_phased(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    trigger: Trigger,
) -> Result<LocalCatalogSyncSummary> {
    let started_at = git_state::unix_now_secs();
    run_local_catalog_sync_with_audit(
        "run_phased",
        || {
            run_local_catalog_sync_pipeline(
                || scan_and_merge(pool, current_config, trigger),
                || pool.with_read(local_catalog_git_paths),
                |paths, fetch_cmd| {
                    let wanted = || current_config().is_ok();
                    let results = refresh_git_states(paths, fetch_cmd, &wanted);
                    // Says why, when it was cut short.
                    current_config().map(|_| results)
                },
                |config, run, git_results| {
                    pool.with_write(|conn| finish_run(conn, config, run, git_results))
                },
            )
        },
        |e| pool.with_write(|conn| record_error_run(conn, started_at, e)),
    )
}

/// Scan and merge, again when the configuration changed in between: the first scan would put
/// back a repo or watch root that the user has just removed.
///
/// Returns the configuration that the merge followed.
fn scan_and_merge(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    trigger: Trigger,
) -> Result<(Config, MergedRun)> {
    let mut config = current_config()?;
    loop {
        let _folders = pool.lock_folders();
        let scan = scan_disk(&config)?;
        let plan = pool.with_read(|conn| plan_changes(conn, &config, scan, trigger))?;
        // Checked under the write lock: a removal that comes later finds the merged rows and
        // deletes them itself.
        let merged = pool.with_write(|conn| {
            let latest = current_config()?;
            if latest != config {
                config = latest;
                return Ok(None);
            }
            merge_catalog_phase(conn, &config, plan).map(Some)
        })?;
        if let Some(run) = merged {
            return Ok((config, run));
        }
        log::debug!("local catalog sync: configuration changed during the scan; scanning again");
    }
}

fn test_local_catalog_sync_delay() {
    if let Ok(ms) = std::env::var("WORKPOT_TEST_LOCAL_CATALOG_SYNC_DELAY_MS")
        && let Ok(ms) = ms.parse::<u64>()
    {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Single-connection variant for unit tests.
pub fn run_full_connection(conn: &Connection, config: &Config) -> Result<LocalCatalogSyncSummary> {
    let started_at = git_state::unix_now_secs();
    run_local_catalog_sync_with_audit(
        "run_full",
        || {
            run_local_catalog_sync_pipeline(
                || {
                    let plan = discover_phase(conn, config)?;
                    Ok((config.clone(), merge_catalog_phase(conn, config, plan)?))
                },
                || local_catalog_git_paths(conn),
                |paths, fetch_cmd| Ok(refresh_git_states(paths, fetch_cmd, &|| true)),
                |config, run, git_results| finish_run(conn, config, run, git_results),
            )
        },
        |e| record_error_run(conn, started_at, e),
    )
}

fn run_local_catalog_sync_with_audit(
    label: &str,
    run: impl FnOnce() -> Result<LocalCatalogSyncSummary>,
    record_error: impl FnOnce(&WorkpotError) -> Result<()>,
) -> Result<LocalCatalogSyncSummary> {
    log::debug!("local catalog sync {label}: start");
    match run() {
        Ok(summary) => {
            log::debug!(
                "local catalog sync {label}: complete added={} removed={} skipped={} git_refreshed={} git_errors={}",
                summary.added,
                summary.removed,
                summary.skipped,
                summary.git_refreshed,
                summary.git_errors
            );
            Ok(summary)
        }
        // The first one has a record already, and the second one is no failure.
        Err(e @ (WorkpotError::LocalCatalogSyncCapExceeded { .. } | WorkpotError::Cancelled)) => {
            Err(e)
        }
        Err(e) => {
            if let Err(audit_err) = record_error(&e) {
                log::warn!("failed to record error audit row: {audit_err}");
            }
            Err(e)
        }
    }
}

fn run_local_catalog_sync_pipeline(
    scan_and_merge: impl FnOnce() -> Result<(Config, MergedRun)>,
    git_paths: impl FnOnce() -> Result<Vec<PathBuf>>,
    refresh: impl FnOnce(Vec<PathBuf>, &str) -> Result<Vec<git_state::GitRefreshResult>>,
    finish: impl FnOnce(&Config, &mut MergedRun, Vec<git_state::GitRefreshResult>) -> Result<()>,
) -> Result<LocalCatalogSyncSummary> {
    test_local_catalog_sync_delay();
    let (config, mut run) = scan_and_merge()?;
    let all_paths = git_paths()?;
    let git_results = refresh(all_paths, &config.fetch)?;
    test_local_catalog_sync_delay();
    finish(&config, &mut run, git_results)?;
    Ok(run.summary)
}

fn finish_run(
    conn: &Connection,
    config: &Config,
    run: &mut MergedRun,
    git_results: Vec<git_state::GitRefreshResult>,
) -> Result<()> {
    persist_local_catalog_git_phase(conn, config, &mut run.summary, git_results)?;
    close_sync_run(conn, run.run_id)
}

fn refresh_git_states(
    all_paths: Vec<PathBuf>,
    fetch_cmd: &str,
    wanted: &(dyn Fn() -> bool + Sync),
) -> Vec<git_state::GitRefreshResult> {
    log::debug!(
        "local catalog sync git second pass: start repos={}",
        all_paths.len()
    );
    let git_pass_started = std::time::Instant::now();
    let git_results = git_state::refresh_all_while(all_paths, fetch_cmd, wanted);
    log::debug!(
        "local catalog sync git second pass: refresh_all elapsed_ms={}",
        git_pass_started.elapsed().as_millis()
    );
    git_results
}

fn warn(warnings: &mut Vec<String>, message: String) {
    log::warn!("{message}");
    warnings.push(message);
}

fn try_resolve_git_common_dir(
    path: &Path,
    path_key: &str,
    warnings: &mut Vec<String>,
) -> Option<String> {
    match resolve_git_common_dir(path) {
        Ok(common) => Some(common.display().to_string()),
        Err(e) => {
            warn(warnings, format!("skip {path_key}: git unavailable: {e}"));
            None
        }
    }
}

fn canonical_watch_roots(config: &Config, warnings: &mut Vec<String>) -> Vec<PathBuf> {
    config
        .watch_roots
        .iter()
        .filter_map(|root| match root.canonicalize() {
            Ok(p) => Some(p),
            Err(e) => {
                warn(warnings, format!("skip watch root {}: {e}", root.display()));
                None
            }
        })
        .collect()
}

fn backfill_empty_git_common_dir(
    conn: &Connection,
    changelog: &mut Vec<ChangeEntry>,
    warnings: &mut Vec<String>,
) -> Result<u32> {
    let mut stmt = conn.prepare(
        "SELECT path FROM locations WHERE git_common_dir = '' OR git_common_dir IS NULL",
    )?;
    let paths: Vec<String> = stmt
        .query_map([], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()?;

    let mut skipped = 0u32;
    for path_key in paths {
        let path = Path::new(&path_key);
        if !path.exists() {
            continue;
        }
        if !catalog::is_git_worktree(path) && !catalog::is_bare_repo(path) {
            continue;
        }
        match try_resolve_git_common_dir(path, &path_key, warnings) {
            Some(common_str) => {
                conn.execute(
                    "UPDATE locations SET git_common_dir = ?1 WHERE path = ?2",
                    params![common_str, path_key],
                )?;
            }
            None => {
                skipped += 1;
                changelog.push(ChangeEntry {
                    path: path_key,
                    action: ACTION_SKIPPED,
                });
            }
        }
    }
    Ok(skipped)
}

fn scan_paths_by_source(conn: &Connection, source: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT path FROM locations WHERE source = ?1 AND excluded = 0")?;
    stmt.query_map(params![source], |row| row.get(0))?
        .collect::<std::result::Result<_, _>>()
        .map_err(WorkpotError::Database)
}

fn collect_stale_scan_paths(
    conn: &Connection,
    configured_roots: &[PathBuf],
    scan_roots: &[PathBuf],
    seen: &HashSet<String>,
) -> Result<Vec<String>> {
    let paths = scan_paths_by_source(conn, SOURCE_SCAN)?;

    let mut stale = Vec::new();
    for path_key in paths {
        let path = Path::new(&path_key);
        if !under_any_root(path, configured_roots) {
            continue;
        }
        // Root still configured but not scannable this run — preserve cataloged repos.
        if !under_any_root(path, scan_roots) {
            continue;
        }
        if !seen.contains(&path_key) {
            stale.push(path_key);
        }
    }
    Ok(stale)
}

/// Whether `path` lies under at least one of `roots`.
fn under_any_root(path: &Path, roots: &[PathBuf]) -> bool {
    roots.iter().any(|root| paths::path_under_root(path, root))
}

/// Whether `path` lies under a configured root that this run could not read.
fn is_under_skipped_root(
    path: &Path,
    configured_roots: &[PathBuf],
    scan_roots: &[PathBuf],
) -> bool {
    under_any_root(path, configured_roots) && !under_any_root(path, scan_roots)
}

/// Scan repos that no configured watch root accounts for (orphans after config edits or partial
/// failures).
///
/// A scanned bare repo brings in its linked worktrees wherever they are, so being outside every
/// root is not enough: the scan must not have seen the repo either. A bare repo that cannot be read
/// in this run says nothing about its worktrees, so they stay.
fn collect_orphan_scan_paths(
    conn: &Connection,
    configured_roots: &[PathBuf],
    scan_roots: &[PathBuf],
    seen: &HashSet<String>,
) -> Result<Vec<String>> {
    Ok(catalog::list_scanned_repos(conn)?
        .into_iter()
        .filter(|repo| {
            !repo.is_excluded
                && !under_any_root(Path::new(&repo.path_key), configured_roots)
                && !seen.contains(&repo.path_key)
                && !is_under_skipped_root(
                    Path::new(&repo.git_common_dir),
                    configured_roots,
                    scan_roots,
                )
                && !is_unreadable_bare_repo(&repo.git_common_dir, seen)
        })
        .map(|repo| repo.path_key)
        .collect())
}

/// Whether the scan has found a bare repo here whose linked worktrees cannot be listed.
fn is_unreadable_bare_repo(git_common_dir: &str, seen: &HashSet<String>) -> bool {
    seen.contains(git_common_dir) && git::list_worktree_paths(Path::new(git_common_dir)).is_err()
}

fn validate_manual_outside_roots(
    conn: &Connection,
    configured_roots: &[PathBuf],
    removes: &mut Vec<String>,
) -> Result<()> {
    let paths = scan_paths_by_source(conn, SOURCE_MANUAL)?;

    for path_key in paths {
        let path = Path::new(&path_key);
        if under_any_root(path, configured_roots) {
            continue;
        }
        if !path.exists() || (!catalog::is_git_worktree(path) && !catalog::is_bare_repo(path)) {
            removes.push(path_key);
        }
    }
    Ok(())
}

fn projected_repo_count(
    conn: &Connection,
    removes: &[String],
    upserts: &[(PathBuf, String)],
) -> Result<i64> {
    let mut paths: HashSet<String> = HashSet::new();
    let mut stmt = conn.prepare("SELECT path FROM locations WHERE excluded = 0")?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
    for row in rows {
        paths.insert(row?);
    }
    for key in removes {
        paths.remove(key);
    }
    for (path, _) in upserts {
        paths.insert(path.display().to_string());
    }
    Ok(i64::try_from(paths.len()).unwrap_or(i64::MAX))
}

fn record_error_run(conn: &Connection, started_at: i64, err: &WorkpotError) -> Result<()> {
    let finished_at = git_state::unix_now_secs();
    let message = err.to_string();
    conn.execute(
        "INSERT INTO local_catalog_sync_runs (started_at, finished_at, status, added_count, removed_count, skipped_count, message)
         VALUES (?1, ?2, 'error', 0, 0, 0, ?3)",
        params![started_at, finished_at, message],
    )?;
    Ok(())
}

fn record_cap_exceeded_run(
    conn: &Connection,
    started_at: i64,
    projected: i64,
    max: u32,
) -> Result<()> {
    let finished_at = git_state::unix_now_secs();
    let message = format!("projected {projected} repos exceeds max {max}");
    conn.execute(
        "INSERT INTO local_catalog_sync_runs (started_at, finished_at, status, added_count, removed_count, skipped_count, message)
         VALUES (?1, ?2, 'cap_exceeded', 0, 0, 0, ?3)",
        params![started_at, finished_at, message],
    )?;
    Ok(())
}

fn insert_sync_run(tx: &Transaction<'_>, started_at: i64) -> Result<i64> {
    tx.execute(
        "INSERT INTO local_catalog_sync_runs (started_at, status) VALUES (?1, 'ok')",
        params![started_at],
    )?;
    Ok(tx.last_insert_rowid())
}

/// Record what the merge has changed. The run goes on with the git state, so it has not finished.
fn record_merge_counts(
    tx: &Transaction<'_>,
    run_id: i64,
    summary: &LocalCatalogSyncSummary,
) -> Result<()> {
    tx.execute(
        "UPDATE local_catalog_sync_runs SET added_count = ?1, removed_count = ?2, skipped_count = ?3
         WHERE id = ?4",
        params![summary.added, summary.removed, summary.skipped, run_id],
    )?;
    Ok(())
}

/// Close the row opened by `insert_sync_run`. That of an interrupted run stays open.
fn close_sync_run(conn: &Connection, run_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE local_catalog_sync_runs SET finished_at = ?1 WHERE id = ?2",
        params![git_state::unix_now_secs(), run_id],
    )?;
    Ok(())
}

/// Attach one freshly registered location to its project and persist its worktrees/branches
/// (used right after a remote clone so the repo is fully usable before the next sync).
pub(crate) fn attach_and_persist_location(conn: &Connection, path_key: &str) -> Result<()> {
    let git_common_dir: String = conn.query_row(
        "SELECT git_common_dir FROM locations WHERE path = ?1",
        params![path_key],
        |row| row.get(0),
    )?;
    let tx = conn.unchecked_transaction()?;
    attach_one_location(&tx, path_key, &git_common_dir)?;
    replace_worktrees(&tx, path_key)?;
    replace_branches(&tx, path_key)?;
    tx.commit()?;
    Ok(())
}

/// Attach every location to a project (create/attach/conflict), then apply overlap merges.
fn sync_project_identity(tx: &Transaction<'_>) -> Result<()> {
    let locations = load_location_paths(tx)?;
    for (path_key, git_common_dir) in &locations {
        if let Err(e) = attach_one_location(tx, path_key, git_common_dir) {
            log::warn!("project attach failed for {path_key}: {e}");
        }
    }

    let snapshots = load_project_snapshots(tx)?;
    for action in merge_overlapping_projects(&snapshots) {
        if let Err(e) = apply_merge_action(tx, &action) {
            log::warn!("project merge failed survivor={}: {e}", action.survivor_id);
        }
    }

    prune_empty_projects(tx)?;
    Ok(())
}

fn load_location_paths(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT path, git_common_dir FROM locations WHERE excluded = 0")?;
    let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn remotes_for_path(path_key: &str) -> Vec<RemoteRef> {
    match git::list_remotes(Path::new(path_key)) {
        Ok(remotes) => remotes
            .into_iter()
            .map(|r| RemoteRef {
                name: r.name,
                url_raw: r.url,
            })
            .collect(),
        Err(e) => {
            log::warn!("list_remotes {path_key}: {e}");
            Vec::new()
        }
    }
}

fn attach_one_location(tx: &Transaction<'_>, path_key: &str, git_common_dir: &str) -> Result<()> {
    let remotes = remotes_for_path(path_key);
    let snapshots = load_project_snapshots(tx)?;
    let result = attach_location(&remotes, git_common_dir, &snapshots);

    let project_id = match result {
        AttachResult::Create {
            project_id,
            root_remote_normalized,
            root_remote_raw,
            root_remote_name,
            remotes_raw,
            ..
        } => {
            insert_project(
                tx,
                &project_id,
                &root_remote_normalized,
                &root_remote_raw,
                path_key,
            )?;
            insert_project_remotes_on_create(
                tx,
                &project_id,
                &root_remote_normalized,
                &root_remote_raw,
                &root_remote_name,
                &remotes_raw,
            )?;
            project_id
        }
        AttachResult::Attach { project_id } => {
            upsert_fork_remotes(tx, &project_id, &remotes)?;
            project_id
        }
        AttachResult::Conflict {
            winner_id,
            candidates,
        } => {
            log::warn!(
                "project attach conflict for {path_key}: winner={winner_id} candidates={candidates:?} (5A, no merge)"
            );
            upsert_fork_remotes(tx, &winner_id, &remotes)?;
            winner_id
        }
    };

    tx.execute(
        "UPDATE locations SET project_id = ?1 WHERE path = ?2",
        params![project_id, path_key],
    )?;
    Ok(())
}

fn insert_project(
    tx: &Transaction<'_>,
    project_id: &str,
    root_remote_normalized: &str,
    root_remote_raw: &str,
    location_path: &str,
) -> Result<()> {
    let name = Path::new(location_path)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(DEFAULT_PROJECT_NAME)
        .to_string();
    let created_at = git_state::unix_now_secs();
    tx.execute(
        "INSERT OR IGNORE INTO projects (id, root_remote_normalized, root_remote_raw, name, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            project_id,
            root_remote_normalized,
            root_remote_raw,
            name,
            created_at
        ],
    )?;
    Ok(())
}

fn insert_project_remotes_on_create(
    tx: &Transaction<'_>,
    project_id: &str,
    root_normalized: &str,
    root_raw: &str,
    root_remote_name: &str,
    remotes_raw: &[(String, String)],
) -> Result<()> {
    insert_project_remote(
        tx,
        project_id,
        ROLE_ROOT,
        ProjectRemote {
            url_normalized: root_normalized,
            url_raw: root_raw,
            remote_name: root_remote_name,
        },
    )?;

    for (name, url_raw) in remotes_raw {
        let Some(normalized) = normalize_remote_url(url_raw) else {
            continue;
        };
        if normalized == root_normalized {
            // Already inserted as root; keep remote_name if this is the elected remote.
            continue;
        }
        insert_project_remote(
            tx,
            project_id,
            ROLE_FORK,
            ProjectRemote {
                url_normalized: &normalized,
                url_raw,
                remote_name: name,
            },
        )?;
    }
    Ok(())
}

/// One git remote of a project, as stored in `project_remotes`.
struct ProjectRemote<'a> {
    url_normalized: &'a str,
    url_raw: &'a str,
    remote_name: &'a str,
}

/// Record `remote` on `project_id` with `role`; an existing identical row is left untouched.
fn insert_project_remote(
    tx: &Transaction<'_>,
    project_id: &str,
    role: &str,
    remote: ProjectRemote<'_>,
) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO project_remotes (project_id, url_normalized, url_raw, role, remote_name)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            project_id,
            remote.url_normalized,
            remote.url_raw,
            role,
            remote.remote_name
        ],
    )?;
    Ok(())
}

fn upsert_fork_remotes(
    tx: &Transaction<'_>,
    project_id: &str,
    remotes: &[RemoteRef],
) -> Result<()> {
    let root_normalized: Option<String> = tx
        .query_row(
            "SELECT root_remote_normalized FROM projects WHERE id = ?1",
            params![project_id],
            |row| row.get(0),
        )
        .optional()?;

    let Some(root_normalized) = root_normalized else {
        log::warn!("upsert_fork_remotes: missing project {project_id}");
        return Ok(());
    };

    for remote in remotes {
        let Some(normalized) = normalize_remote_url(&remote.url_raw) else {
            continue;
        };
        // A remote matching the project root is never demoted or duplicated: ensure a root row.
        let role = if normalized == root_normalized {
            ROLE_ROOT
        } else {
            ROLE_FORK
        };
        insert_project_remote(
            tx,
            project_id,
            role,
            ProjectRemote {
                url_normalized: &normalized,
                url_raw: &remote.url_raw,
                remote_name: &remote.name,
            },
        )?;
    }
    Ok(())
}

fn load_project_snapshots(conn: &Connection) -> Result<Vec<ProjectSnapshot>> {
    let project_rows = load_project_rows(conn)?;
    let (mut remotes_by_project, root_via_upstream) = load_project_remote_sets(conn)?;
    let location_counts = load_location_counts(conn)?;

    let mut snapshots = Vec::with_capacity(project_rows.len());
    for (id, root_remote_normalized, created_at) in project_rows {
        let mut remotes_normalized = remotes_by_project.remove(&id).unwrap_or_default();
        remotes_normalized.insert(root_remote_normalized.clone());
        let via = root_via_upstream.get(&id).copied().unwrap_or(false);
        let location_count = location_counts.get(&id).copied().unwrap_or(0);
        snapshots.push(ProjectSnapshot {
            id,
            root_remote_normalized,
            remotes_normalized,
            location_count,
            created_at,
            root_via_upstream: via,
        });
    }
    Ok(snapshots)
}

/// `(id, root_remote_normalized, created_at)` of every project, oldest first.
fn load_project_rows(conn: &Connection) -> Result<Vec<(String, String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT id, root_remote_normalized, created_at FROM projects ORDER BY created_at, id",
    )?;
    let rows: Vec<(String, String, i64)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
        .collect::<std::result::Result<_, _>>()?;
    Ok(rows)
}

/// Normalized remote URLs per project id.
type RemotesByProject = HashMap<String, HashSet<String>>;
/// Per project id: whether its root remote is the `upstream` remote.
type RootViaUpstream = HashMap<String, bool>;

fn load_project_remote_sets(conn: &Connection) -> Result<(RemotesByProject, RootViaUpstream)> {
    let mut remotes_by_project = RemotesByProject::new();
    let mut root_via_upstream = RootViaUpstream::new();
    let mut stmt =
        conn.prepare("SELECT project_id, url_normalized, role, remote_name FROM project_remotes")?;
    let remote_rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    })?;
    for row in remote_rows {
        let (project_id, url_normalized, role, remote_name) = row?;
        remotes_by_project
            .entry(project_id.clone())
            .or_default()
            .insert(url_normalized);
        if role == ROLE_ROOT {
            let via = remote_name.as_deref() == Some(UPSTREAM_REMOTE_NAME);
            root_via_upstream.insert(project_id, via);
        }
    }
    Ok((remotes_by_project, root_via_upstream))
}

/// Non-excluded location count per project.
fn load_location_counts(conn: &Connection) -> Result<HashMap<String, usize>> {
    let mut location_counts: HashMap<String, usize> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT project_id, COUNT(*) FROM locations
         WHERE project_id IS NOT NULL AND excluded = 0
         GROUP BY project_id",
    )?;
    let count_rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in count_rows {
        let (project_id, count) = row?;
        location_counts.insert(project_id, usize::try_from(count).unwrap_or(usize::MAX));
    }
    Ok(location_counts)
}

fn apply_merge_action(tx: &Transaction<'_>, action: &MergeAction) -> Result<()> {
    ensure_survivor_row(tx, action)?;

    let mut source_ids = action.absorbed_ids.clone();
    if action.prior_survivor_id != action.survivor_id {
        source_ids.push(action.prior_survivor_id.clone());
    }

    for src in &source_ids {
        if src == &action.survivor_id {
            continue;
        }
        migrate_project_remotes(tx, src, &action.survivor_id)?;
        tx.execute(
            "UPDATE locations SET project_id = ?1 WHERE project_id = ?2",
            params![action.survivor_id, src],
        )?;
        tx.execute("DELETE FROM projects WHERE id = ?1", params![src])?;
    }

    // Keep survivor root metadata sticky to the elected survivor root.
    tx.execute(
        "UPDATE projects SET root_remote_normalized = ?1 WHERE id = ?2",
        params![action.root_remote_normalized, action.survivor_id],
    )?;
    Ok(())
}

fn ensure_survivor_row(tx: &Transaction<'_>, action: &MergeAction) -> Result<()> {
    let exists: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM projects WHERE id = ?1",
            params![action.survivor_id],
            |row| row.get(0),
        )
        .optional()?;
    if exists.is_some() {
        return Ok(());
    }

    // Id rewrite: clone prior survivor under the canonical project_id_for_root id.
    let prior = &action.prior_survivor_id;
    let (root_raw, name): (Option<String>, Option<String>) = tx
        .query_row(
            "SELECT root_remote_raw, name FROM projects WHERE id = ?1",
            params![prior],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .unwrap_or((None, None));

    tx.execute(
        "INSERT INTO projects (id, root_remote_normalized, root_remote_raw, name, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            action.survivor_id,
            action.root_remote_normalized,
            root_raw,
            name.unwrap_or_else(|| DEFAULT_PROJECT_NAME.to_string()),
            action.created_at
        ],
    )?;
    Ok(())
}

fn migrate_project_remotes(tx: &Transaction<'_>, from_id: &str, to_id: &str) -> Result<()> {
    // Drop remotes on the source that would collide on (project_id, url_raw) after move.
    tx.execute(
        "DELETE FROM project_remotes
         WHERE project_id = ?1
           AND url_raw IN (SELECT url_raw FROM project_remotes WHERE project_id = ?2)",
        params![from_id, to_id],
    )?;
    // Source root remotes become forks on the survivor unless they match survivor root.
    let survivor_root: String = tx.query_row(
        "SELECT root_remote_normalized FROM projects WHERE id = ?1",
        params![to_id],
        |row| row.get(0),
    )?;
    tx.execute(
        "UPDATE project_remotes
         SET role = CASE WHEN url_normalized = ?1 THEN ?3 ELSE ?4 END
         WHERE project_id = ?2",
        params![survivor_root, from_id, ROLE_ROOT, ROLE_FORK],
    )?;
    tx.execute(
        "UPDATE project_remotes SET project_id = ?1 WHERE project_id = ?2",
        params![to_id, from_id],
    )?;
    Ok(())
}

fn prune_empty_projects(conn: &Connection) -> Result<()> {
    conn.execute(
        "DELETE FROM projects
         WHERE id NOT IN (
           SELECT DISTINCT project_id FROM locations
           WHERE project_id IS NOT NULL
         )",
        [],
    )?;
    Ok(())
}

/// Bring the persisted branches and worktrees of one location up to date.
pub(crate) fn refresh_location_git_graph(conn: &Connection, location_path: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    replace_worktrees(&tx, location_path)?;
    replace_branches(&tx, location_path)?;
    tx.commit()?;
    Ok(())
}

fn persist_location_git_graph(tx: &Transaction<'_>) -> Result<()> {
    let locations: Vec<(String, Vec<WorktreeRow>)> = load_location_paths(tx)?
        .into_iter()
        .map(|(path_key, _)| {
            let worktrees = worktrees_on_disk(&path_key);
            (path_key, worktrees)
        })
        .collect();
    // First for all of them: a worktree may have moved from one location to another.
    for (path_key, worktrees) in &locations {
        if let Err(e) = delete_stale_worktrees(tx, path_key, worktrees) {
            log::warn!("delete stale worktrees of {path_key}: {e}");
        }
    }
    for (path_key, worktrees) in &locations {
        if let Err(e) = upsert_worktrees(tx, path_key, worktrees) {
            log::warn!("replace worktrees for {path_key}: {e}");
        }
        if let Err(e) = replace_branches(tx, path_key) {
            log::warn!("replace branches for {path_key}: {e}");
        }
    }
    Ok(())
}

/// Path and checked-out branch.
type WorktreeRow = (String, Option<String>);

/// Empty when the repo cannot be read.
fn worktrees_on_disk(location_path: &str) -> Vec<WorktreeRow> {
    match git::list_worktree_rows(Path::new(location_path)) {
        Ok(rows) => to_worktree_rows(rows),
        Err(e) => {
            log::warn!("list_worktree_rows {location_path}: {e}");
            Vec::new()
        }
    }
}

fn to_worktree_rows(heads: Vec<WorktreeHead>) -> Vec<WorktreeRow> {
    heads
        .into_iter()
        .map(|(path, head_branch)| (path.display().to_string(), head_branch))
        .collect()
}

fn replace_worktrees(tx: &Transaction<'_>, location_path: &str) -> Result<()> {
    save_worktrees(tx, location_path, &worktrees_on_disk(location_path))
}

fn save_worktrees(
    tx: &Transaction<'_>,
    location_path: &str,
    worktrees: &[WorktreeRow],
) -> Result<()> {
    delete_stale_worktrees(tx, location_path, worktrees)?;
    upsert_worktrees(tx, location_path, worktrees)
}

/// Save worktrees and branches that were read before. `None` keeps the ones that are stored.
pub(crate) fn save_location_git_graph(
    tx: &Transaction<'_>,
    location_path: &str,
    worktrees: Option<Vec<WorktreeHead>>,
    branches: Option<&[BranchRef]>,
) -> Result<()> {
    if let Some(worktrees) = worktrees {
        save_worktrees(tx, location_path, &to_worktree_rows(worktrees))?;
    }
    match branches {
        Some(branches) => save_branches(tx, location_path, branches),
        None => Ok(()),
    }
}

fn delete_stale_worktrees(
    tx: &Transaction<'_>,
    location_path: &str,
    worktrees: &[WorktreeRow],
) -> Result<()> {
    let stored = tx
        .prepare_cached("SELECT path FROM worktrees WHERE location_path = ?1")?
        .query_map(params![location_path], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    for path in stored {
        if !worktrees.iter().any(|(kept, _)| *kept == path) {
            tx.execute("DELETE FROM worktrees WHERE path = ?1", params![path])?;
        }
    }
    Ok(())
}

/// A repo and its linked worktree can both be in the catalog, and git lists the same worktrees for
/// each. A row stays with the location that has it, or it would go back and forth on every sync.
fn upsert_worktrees(
    tx: &Transaction<'_>,
    location_path: &str,
    worktrees: &[WorktreeRow],
) -> Result<()> {
    for (path, head_branch) in worktrees {
        tx.execute(
            "INSERT INTO worktrees (path, location_path, head_branch) VALUES (?1, ?2, ?3)
             ON CONFLICT (path) DO UPDATE SET head_branch = excluded.head_branch
             WHERE head_branch IS NOT excluded.head_branch",
            params![path, location_path, head_branch],
        )?;
    }
    Ok(())
}

fn replace_branches(tx: &Transaction<'_>, location_path: &str) -> Result<()> {
    let refs = git::list_branch_refs(Path::new(location_path)).unwrap_or_else(|e| {
        log::warn!("list_branch_refs {location_path}: {e}");
        Vec::new()
    });
    save_branches(tx, location_path, &refs)
}

/// Writes only what differs, so that a refresh without news changes nothing.
fn save_branches(tx: &Transaction<'_>, location_path: &str, refs: &[BranchRef]) -> Result<()> {
    let stored: HashSet<BranchRef> = catalog::list_location_branches(tx, location_path)?
        .into_iter()
        .collect();
    let current: HashSet<&BranchRef> = refs.iter().collect();
    for branch in stored.iter().filter(|branch| !current.contains(branch)) {
        tx.execute(
            "DELETE FROM branches
             WHERE location_path = ?1 AND kind = ?2 AND name = ?3 AND remote_name = ?4",
            params![
                location_path,
                branch.kind.as_str(),
                branch.name,
                branch.remote_name,
            ],
        )?;
    }
    for branch in refs.iter().filter(|branch| !stored.contains(branch)) {
        tx.execute(
            "INSERT OR IGNORE INTO branches (location_path, name, kind, tip_oid, remote_name)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                location_path,
                branch.name,
                branch.kind.as_str(),
                branch.tip_oid,
                branch.remote_name,
            ],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infra::store;

    fn conn_with_scan_path(path_key: &str) -> rusqlite::Connection {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("workpot.db");
        let conn = store::open_connection(&db_path).expect("open db");
        conn.execute(
            "INSERT INTO locations (path, name, registered_at, source, git_common_dir, excluded)
             VALUES (?1, 'demo', 0, ?2, '', 0)",
            params![path_key, SOURCE_SCAN],
        )
        .expect("insert scan row");
        std::mem::forget(dir);
        conn
    }

    #[test]
    fn collect_orphan_scan_paths_honors_configured_roots_without_canonicalization() {
        let configured = PathBuf::from("/tmp/workpot-nonexistent-root-demo");
        let repo_key = format!("{}/myrepo", configured.display());
        let conn = conn_with_scan_path(&repo_key);

        let seen = HashSet::new();
        let orphans =
            collect_orphan_scan_paths(&conn, std::slice::from_ref(&configured), &[], &seen)
                .expect("collect orphans");
        assert!(
            orphans.is_empty(),
            "repos under a configured root must not be purged when the root is absent from the canonical set"
        );

        let orphans_without_configured = collect_orphan_scan_paths(&conn, &[], &[], &seen)
            .expect("collect orphans without configured roots");
        assert_eq!(orphans_without_configured, vec![repo_key]);
    }

    #[test]
    fn canonical_watch_roots_omits_nonexistent_paths() {
        let mut config = Config::default();
        config
            .watch_roots
            .push(PathBuf::from("/tmp/workpot-missing-watch-root-nope-xyz"));
        let temp = std::env::temp_dir();
        config.watch_roots.push(temp.clone());

        let mut warnings = Vec::new();
        let roots = canonical_watch_roots(&config, &mut warnings);
        assert!(
            matches!(&warnings[..], [only] if only.contains("workpot-missing-watch-root")),
            "{warnings:?}"
        );
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0], temp.canonicalize().expect("temp canon"));
    }

    #[test]
    fn projected_repo_count_applies_removes_and_upserts() {
        let existing = "/tmp/workpot-projected-count-existing";
        let conn = conn_with_scan_path(existing);
        let replacement = PathBuf::from("/tmp/workpot-projected-count-replacement");

        let count = projected_repo_count(
            &conn,
            &[existing.to_string()],
            &[(replacement, String::new())],
        )
        .expect("projected count");
        assert_eq!(count, 1);
    }

    #[test]
    fn collect_stale_scan_paths_skips_repos_when_configured_root_not_scanned() {
        let configured = PathBuf::from("/tmp/workpot-nonexistent-root-demo");
        let repo_key = format!("{}/myrepo", configured.display());
        let conn = conn_with_scan_path(&repo_key);
        let seen = HashSet::new();

        let stale = collect_stale_scan_paths(&conn, std::slice::from_ref(&configured), &[], &seen)
            .expect("collect stale");
        assert!(
            stale.is_empty(),
            "repos under an unscannable configured root must not be marked stale"
        );
    }

    /// A sync that sees `before` first and `after` from then on, as when the user changes the
    /// configuration during the scan. Returns the paths in the catalog.
    fn merge_with_changing_config(before: &Config, after: &Config) -> Vec<String> {
        let dir = tempfile::tempdir().expect("tempdir");
        let pool = crate::infra::store::open_pool(&dir.path().join("workpot.db")).expect("pool");
        let first_call = std::sync::atomic::AtomicBool::new(true);
        let current_config = || {
            let first = first_call.swap(false, std::sync::atomic::Ordering::Relaxed);
            Ok(if first { before } else { after }.clone())
        };

        let (used, _summary) =
            scan_and_merge(&pool, &current_config, Trigger::User).expect("merge");

        assert_eq!(&used, after);
        let paths = pool.with_read(local_catalog_git_paths).expect("paths");
        paths.iter().map(|p| p.display().to_string()).collect()
    }

    #[test]
    fn scan_and_merge_follows_a_config_that_changes_during_the_scan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().canonicalize().expect("canonical path");
        let repo = root.join("sample");
        git2::Repository::init(&repo).expect("init");
        let watching = Config {
            watch_roots: vec![root.clone()],
            ..Config::default()
        };
        let excluding = Config {
            excludes: vec![format!("{}/**", root.display()), root.display().to_string()],
            ..watching.clone()
        };

        let removed: Vec<String> = Vec::new();
        assert_eq!(
            merge_with_changing_config(&watching, &Config::default()),
            removed
        );
        assert_eq!(merge_with_changing_config(&watching, &excluding), removed);
        assert_eq!(
            merge_with_changing_config(&Config::default(), &watching),
            [repo.display().to_string()]
        );
    }
}
