//! Clone indexed remote repos into their planned `clone_path` and register them in the catalog.

use crate::domain::Config;
use crate::domain::config::{ClonePolicy, GitProtocol, RemoteSource};
use crate::error::{Result, WorkpotError};
use crate::infra::db::DbPool;
use crate::infra::remote_provider::RemoteApi;
use crate::infra::unattended::{self, Patience};
use crate::services::remote_catalog::{self, RemoteRepoRecord};
use crate::services::remote_catalog_store::{clear_clone_error, replace_clone_errors};
use crate::services::sync::CurrentConfig;
use crate::services::{catalog, git_state, local_catalog_sync};
use globset::{Glob, GlobSet, GlobSetBuilder};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Synthetic path segment appended to a candidate path when testing exclude globs.
const EXCLUDE_PROBE_SEGMENT: &str = "_";

/// Parallel clones during an `auto` sync.
const AUTO_CLONE_THREADS: usize = 4;

/// Longer than any clone that gets somewhere. Ends one whose connection is dead.
const TIME_LIMIT: Duration = Duration::from_secs(60 * 60);

/// Who wants a clone.
#[derive(Clone, Copy)]
enum Occasion<'a> {
    /// A user, who waits for it.
    Request,
    /// A sync, for as long as it can read the configuration.
    Sync(CurrentConfig<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloneOutcome {
    /// Catalog `locations.path` of the clone.
    pub local_path: PathBuf,
    /// `true` when the repo was already cloned and nothing was done.
    pub already_cloned: bool,
}

fn in_flight() -> &'static Mutex<HashSet<String>> {
    static SET: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// RAII claim on one repo so two clones (button + auto sync) never race on the same target.
struct CloneLease(String);

impl CloneLease {
    fn acquire(record: &RemoteRepoRecord) -> Result<Self> {
        let key = record.clone_path.display().to_string();
        let mut set = in_flight()
            .lock()
            .map_err(|_| WorkpotError::Config("clone registry lock poisoned".into()))?;
        if !set.insert(key.clone()) {
            return Err(WorkpotError::InvalidInput(format!(
                "clone already in progress for {}",
                record.full_path
            )));
        }
        Ok(Self(key))
    }
}

impl Drop for CloneLease {
    fn drop(&mut self) {
        match in_flight().lock() {
            Ok(mut set) => {
                set.remove(&self.0);
            }
            Err(_) => log::warn!("clone registry lock poisoned; lease {} leaked", self.0),
        }
    }
}

/// URL to clone for `record` using the effective protocol (source override, else the CLI's
/// `git_protocol`, else HTTPS).
fn clone_url(
    api: &dyn RemoteApi,
    source: &RemoteSource,
    record: &RemoteRepoRecord,
) -> Result<String> {
    let protocol = source
        .protocol
        .or_else(|| api.cli_git_protocol(source))
        .unwrap_or(GitProtocol::Https);
    let (preferred, fallback) = match protocol {
        GitProtocol::Ssh => (&record.ssh_url, &record.https_url),
        GitProtocol::Https => (&record.https_url, &record.ssh_url),
    };
    preferred
        .clone()
        .or_else(|| fallback.clone())
        .ok_or_else(|| WorkpotError::CloneFailed(format!("{} has no clone URL", record.full_path)))
}

/// Clone `record` (no-op when already cloned). Works under every clone policy.
fn clone_remote_repo(
    pool: &DbPool,
    config: &Config,
    api: &dyn RemoteApi,
    record: &RemoteRepoRecord,
    occasion: Occasion<'_>,
) -> Result<CloneOutcome> {
    let source = config
        .remote(&record.source_id)
        .ok_or_else(|| WorkpotError::NotFound(format!("remote source {:?}", record.source_id)))
        .map_err(|e| log_clone_failure(record, e))?;

    let _lease = CloneLease::acquire(record).map_err(|e| log_clone_failure(record, e))?;

    // Re-check under the lease: a concurrent clone may have just finished.
    if let Some(local) =
        cataloged_clone_path(pool, record).map_err(|e| log_clone_failure(record, e))?
    {
        return Ok(CloneOutcome {
            local_path: PathBuf::from(local),
            already_cloned: true,
        });
    }

    let url = clone_url(api, source, record).map_err(|e| log_clone_failure(record, e))?;
    let target = record.clone_path.as_path();
    let target_existed = prepare_clone_target(target).map_err(|e| log_clone_failure(record, e))?;
    // `clone_into` logs its own failure.
    clone_into(&url, target, target_existed, &record.full_path, occasion)?;

    let local_path = match register_clone(pool, config, target) {
        Ok(path) => path,
        Err(e) => {
            log::warn!(
                "registering clone of {} ({}) failed: {e}; removing {}",
                record.full_path,
                record.source_id,
                target.display()
            );
            remove_fresh_clone(target, target_existed);
            return Err(e);
        }
    };
    if let Err(e) = pool.with_write(|conn| clear_clone_error(conn, record)) {
        log::warn!(
            "cannot forget the failed clone of {}: {e}",
            record.full_path
        );
    }
    Ok(CloneOutcome {
        local_path,
        already_cloned: false,
    })
}

/// Log a pre-clone failure (it only reaches the sync summary as a string) and pass it on.
fn log_clone_failure(record: &RemoteRepoRecord, e: WorkpotError) -> WorkpotError {
    log::warn!(
        "clone of {} (source {}) failed: {e}",
        record.full_path,
        record.source_id
    );
    e
}

/// Catalog path of the local clone of `record`, when one is already registered.
fn cataloged_clone_path(pool: &DbPool, record: &RemoteRepoRecord) -> Result<Option<String>> {
    pool.with_read(|conn| {
        if remote_catalog::is_cloned(conn, record)? {
            remote_catalog::local_path_for(conn, record)
        } else {
            Ok(None)
        }
    })
}

/// Validate and prepare `target` for `git clone`; returns whether it already existed (as an
/// empty directory).
fn prepare_clone_target(target: &Path) -> Result<bool> {
    let target_existed = target.exists();
    if target_existed && !is_empty_dir(target) {
        return Err(WorkpotError::CloneFailed(format!(
            "target already exists and is not empty: {}",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    Ok(target_existed)
}

/// Run `git clone`, removing a partial checkout we created when it fails.
fn clone_into(
    url: &str,
    target: &Path,
    target_existed: bool,
    full_path: &str,
    occasion: Occasion<'_>,
) -> Result<()> {
    log::info!("cloning {full_path} into {}", target.display());
    if let Err(e) = run_git_clone(url, target, occasion) {
        if !target_existed
            && target.exists()
            && let Err(rm) = std::fs::remove_dir_all(target)
        {
            log::warn!(
                "failed to clean up partial clone {}: {rm}",
                target.display()
            );
        }
        log::warn!("clone of {full_path} failed: {e}");
        return Err(e);
    }
    Ok(())
}

/// Remove the checkout this call just cloned so a retry is not blocked by a non-empty target.
/// Only called right after `clone_into` succeeded; restores the empty directory if one pre-existed.
fn remove_fresh_clone(target: &Path, target_existed: bool) {
    if let Err(e) = std::fs::remove_dir_all(target) {
        log::warn!(
            "failed to remove unregistered clone {}: {e}",
            target.display()
        );
        return;
    }
    if target_existed && let Err(e) = std::fs::create_dir_all(target) {
        log::warn!(
            "failed to restore empty directory {}: {e}",
            target.display()
        );
    }
}

/// Register the fresh clone in the catalog and persist its location + git state.
///
/// `register_manual` inserts the `locations` row in its own (auto-commit) statement and
/// `attach_and_persist_location` opens its own transaction, so the two cannot share one. When the
/// attach fails after we inserted the row, it is deleted again so a retry is not wedged on
/// `AlreadyRegistered`. A row that pre-existed is never deleted: it is adopted when a sync found
/// the folder while git was still filling it, and refused when the user has hidden the repo.
fn register_clone(pool: &DbPool, config: &Config, target: &Path) -> Result<PathBuf> {
    pool.with_write(|conn| {
        // Looked up first: at the repo limit, registering fails whether or not the row exists.
        let target_key = target.canonicalize()?.display().to_string();
        let (registered, is_new_row) = match catalog::get_repo_by_path(conn, &target_key) {
            Ok(existing) => (existing, false),
            Err(WorkpotError::NotFound(_)) => {
                (catalog::register_manual(conn, config, target)?, true)
            }
            Err(e) => return Err(e),
        };
        let path_key = registered.path.display().to_string();
        if let Err(e) = local_catalog_sync::attach_and_persist_location(conn, &path_key) {
            if is_new_row
                && let Err(del) = conn.execute(
                    "DELETE FROM locations WHERE path = ?1",
                    rusqlite::params![path_key],
                )
            {
                log::warn!(
                    "failed to remove orphan catalog row {path_key} after attach failure: {del}"
                );
            }
            return Err(e);
        }
        if let Err(e) = git_state::refresh_and_persist(conn, &registered.path) {
            log::warn!("git state after clone {}: {e}", registered.path.display());
        }
        Ok(registered.path)
    })
}

fn is_empty_dir(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) => {
            log::warn!(
                "cannot list {}: {e}; treating it as non-empty",
                path.display()
            );
            false
        }
    }
}

fn run_git_clone(url: &str, target: &Path, occasion: Occasion<'_>) -> Result<()> {
    let mut cmd = unattended::git();
    cmd.env("GIT_ALLOW_PROTOCOL", "https:http:ssh:git:file");
    cmd.args(["clone", "--quiet", "--"]).arg(url).arg(target);
    unattended::use_ssh_batch_mode(&mut cmd, None);
    let wanted: &dyn Fn() -> bool = match occasion {
        Occasion::Request => &|| true,
        Occasion::Sync(current_config) => {
            unattended::expect_nobody(&mut cmd);
            &move || current_config().is_ok()
        }
    };
    let patience = Patience {
        limit: TIME_LIMIT,
        wanted,
    };
    let finished = unattended::run_within(cmd, patience)
        .map_err(|e| WorkpotError::CloneFailed(format!("failed to run git: {e}")))?;
    if finished.status.success() {
        return Ok(());
    }
    Err(WorkpotError::CloneFailed(if finished.printed.is_empty() {
        format!("git clone exited with {}", finished.status)
    } else {
        finished.printed
    }))
}

/// Resolve `identifier` to a remote record and clone it.
pub(crate) fn clone_by_identifier(
    pool: &DbPool,
    config: &Config,
    api: &dyn RemoteApi,
    identifier: &str,
) -> Result<CloneOutcome> {
    let record = pool
        .with_read(|conn| remote_catalog::resolve_remote_identifier(conn, identifier))?
        .ok_or_else(|| WorkpotError::NotFound(identifier.to_string()))?;
    clone_remote_repo(pool, config, api, &record, Occasion::Request)
}

/// Glob set of the user-chosen excludes only (not the built-in scan defaults). An invalid glob
/// is an error, like `discovery::build_exclude_set`, so callers never clone past a broken rule.
fn build_user_exclude_set(config: &Config) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pat in &config.excludes {
        builder.add(
            Glob::new(pat)
                .map_err(|e| WorkpotError::Config(format!("invalid exclude glob {pat:?}: {e}")))?,
        );
    }
    builder
        .build()
        .map_err(|e| WorkpotError::Config(format!("exclude glob set: {e}")))
}

/// `path` matched against the user excludes (canonical path), so a repo removed with
/// `workpot repo remove` is never re-cloned automatically.
fn excluded_by_user(set: &GlobSet, path: &Path) -> bool {
    if set.is_empty() {
        return false;
    }
    let canonical = canonicalize_lenient(path);
    // A `dir/**` exclude must also match `dir` itself, so probe one synthetic child as well.
    set.is_match(&canonical) || set.is_match(canonical.join(EXCLUDE_PROBE_SEGMENT))
}

/// Canonicalize the deepest existing ancestor and re-append the missing tail.
fn canonicalize_lenient(path: &Path) -> PathBuf {
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    let mut current = path;
    loop {
        if let Ok(canon) = current.canonicalize() {
            let mut out = canon;
            out.extend(tail.iter().rev());
            return out;
        }
        match (current.parent(), current.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name);
                current = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// Indexed repos of `source` that `auto` policy should clone now: not cloned, allowed by the
/// archive filter and user excludes, and whose target path is free. Errors (e.g. an invalid
/// exclude glob) skip the whole pass rather than cloning past a rule that cannot be evaluated.
fn pending_auto_clones(
    pool: &DbPool,
    config: &Config,
    source: &RemoteSource,
) -> Result<Vec<RemoteRepoRecord>> {
    let excludes = build_user_exclude_set(config)?;
    let rows =
        pool.with_read(|conn| remote_catalog::list_present_for_source(conn, &source.name))?;
    Ok(rows
        .into_iter()
        .filter(|(rec, cloned)| {
            !cloned
                && (!rec.archived || source.include_archived)
                && !excluded_by_user(&excludes, &rec.clone_path)
                && (!rec.clone_path.exists() || is_empty_dir(&rec.clone_path))
        })
        .map(|(rec, _)| rec)
        .collect())
}

/// Clone `record` unless the user has changed `source` or excluded the repo since the sync began.
/// Returns whether it is cloned.
fn auto_clone(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    api: &dyn RemoteApi,
    source: &RemoteSource,
    record: &RemoteRepoRecord,
) -> Result<bool> {
    let config = current_config()?;
    if config.remote(&source.name) != Some(source)
        || excluded_by_user(&build_user_exclude_set(&config)?, &record.clone_path)
    {
        log::info!(
            "auto-clone: skipping {}, no longer wanted",
            record.full_path
        );
        return Ok(false);
    }
    let occasion = Occasion::Sync(current_config);
    clone_remote_repo(pool, &config, api, record, occasion).map(|_| true)
}

/// Clone `records` on a bounded thread pool (the global pool if one cannot be built); each
/// result is as in [`auto_clone`], or what went wrong, safe to show.
fn clone_in_parallel(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    api: &dyn RemoteApi,
    source: &RemoteSource,
    records: &[RemoteRepoRecord],
) -> Vec<std::result::Result<bool, String>> {
    if records.is_empty() {
        return Vec::new();
    }
    let run = |records: &[RemoteRepoRecord]| -> Vec<std::result::Result<bool, String>> {
        records
            .par_iter()
            .map(|rec| {
                auto_clone(pool, current_config, api, source, rec)
                    .map_err(|e| unattended::printable(&e.to_string()))
            })
            .collect()
    };
    match rayon::ThreadPoolBuilder::new()
        .num_threads(AUTO_CLONE_THREADS)
        .build()
    {
        Ok(thread_pool) => thread_pool.install(|| run(records)),
        Err(e) => {
            log::warn!("auto-clone thread pool: {e}; running on the global pool");
            run(records)
        }
    }
}

/// `auto` policy: clone every indexed, not-yet-cloned repo of `source`. Returns
/// `(cloned, errors)` where errors are `"full_path: message"`. The catalog keeps the errors until
/// the next time, because a sync can run without anybody who would see them.
pub(crate) fn auto_clone_source(
    pool: &DbPool,
    current_config: CurrentConfig<'_>,
    api: &dyn RemoteApi,
    source: &RemoteSource,
) -> (u32, Vec<String>) {
    if source.clone_policy != ClonePolicy::Auto {
        return (0, Vec::new());
    }
    let pending = current_config().and_then(|config| pending_auto_clones(pool, &config, source));
    let todo = match pending {
        Ok(todo) => todo,
        Err(WorkpotError::Cancelled) => return (0, Vec::new()),
        Err(e) => {
            log::warn!("auto-clone {}: {e}", source.name);
            return (0, vec![format!("{}: {e}", source.name)]);
        }
    };
    let results = clone_in_parallel(pool, current_config, api, source, &todo);
    let mut cloned = 0u32;
    let mut failures = Vec::new();
    for (record, result) in todo.iter().zip(results) {
        match result {
            Ok(is_cloned) => cloned += u32::from(is_cloned),
            Err(e) => failures.push((record, e)),
        }
    }
    if matches!(current_config(), Err(WorkpotError::Cancelled)) {
        // Clones that were stopped have not failed.
        return (cloned, Vec::new());
    }
    if let Err(e) = pool.with_write(|conn| replace_clone_errors(conn, source, &failures)) {
        log::warn!("auto-clone {}: cannot save the errors: {e}", source.name);
    }
    let errors = failures
        .into_iter()
        .map(|(record, e)| format!("{}: {e}", record.full_path))
        .collect();
    (cloned, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::remote_catalog::RemoteState;

    fn record(clone_path: &str) -> RemoteRepoRecord {
        RemoteRepoRecord {
            source_id: "acme".into(),
            full_path: "acme/api".into(),
            name: "api".into(),
            web_url: None,
            ssh_url: None,
            https_url: None,
            url_normalized: "git.example.com/acme/api".into(),
            default_branch: None,
            archived: false,
            description: None,
            clone_path: PathBuf::from(clone_path),
            state: RemoteState::Present,
            first_seen_at: 0,
            last_seen_at: 0,
        }
    }

    #[test]
    fn clone_lease_refuses_a_second_claim_until_the_first_is_dropped() {
        let rec = record("/nonexistent/workpot-lease-test/api");
        let first = CloneLease::acquire(&rec).expect("first claim");
        let err = CloneLease::acquire(&rec)
            .err()
            .expect("second claim must be refused");
        assert!(
            matches!(&err, WorkpotError::InvalidInput(m) if m.contains("already in progress")),
            "{err:?}"
        );
        // Another checkout path is independent.
        let other = record("/nonexistent/workpot-lease-test/web");
        let _other = CloneLease::acquire(&other).expect("different path");

        drop(first);
        CloneLease::acquire(&rec).expect("released lease can be claimed again");
    }

    fn config_with_excludes(excludes: &[&str]) -> Config {
        Config {
            excludes: excludes.iter().map(|s| (*s).to_string()).collect(),
            ..Config::default()
        }
    }

    #[test]
    fn invalid_user_exclude_glob_is_an_error_not_a_skipped_rule() {
        let err = build_user_exclude_set(&config_with_excludes(&["/ok/**", "["]))
            .expect_err("invalid glob");
        assert!(
            matches!(&err, WorkpotError::Config(m) if m.contains("invalid exclude glob")),
            "{err:?}"
        );
    }

    #[test]
    fn user_excludes_match_the_directory_itself_and_its_children() {
        let set =
            build_user_exclude_set(&config_with_excludes(&["/nonexistent/skip/**"])).expect("set");
        assert!(excluded_by_user(&set, Path::new("/nonexistent/skip")));
        assert!(excluded_by_user(&set, Path::new("/nonexistent/skip/a/b")));
        assert!(!excluded_by_user(&set, Path::new("/nonexistent/other")));
        let empty = build_user_exclude_set(&config_with_excludes(&[])).expect("empty");
        assert!(!excluded_by_user(&empty, Path::new("/nonexistent/skip")));
    }

    struct NoApi;

    use crate::infra::remote_provider::Wanted;

    impl RemoteApi for NoApi {
        fn list_repos(
            &self,
            _: &RemoteSource,
            _: Wanted<'_>,
        ) -> std::result::Result<
            Vec<crate::infra::remote_provider::RemoteRepoInfo>,
            crate::infra::remote_provider::RemoteError,
        > {
            unreachable!("clone never lists")
        }
        fn repo_exists(
            &self,
            _: &RemoteSource,
            _: &str,
            _: Wanted<'_>,
        ) -> std::result::Result<bool, crate::infra::remote_provider::RemoteError> {
            unreachable!("clone never probes existence")
        }
        fn cli_git_protocol(&self, _: &RemoteSource) -> Option<GitProtocol> {
            unreachable!("the lease is refused before the URL is resolved")
        }
    }

    /// Tiny capturing logger (this lib test binary has no other logger).
    static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
    struct Capture;
    impl log::Log for Capture {
        fn enabled(&self, m: &log::Metadata) -> bool {
            m.level() <= log::Level::Warn
        }
        fn log(&self, r: &log::Record) {
            if self.enabled(r.metadata())
                && let Ok(mut w) = WARNINGS.lock()
            {
                w.push(r.args().to_string());
            }
        }
        fn flush(&self) {}
    }

    #[test]
    fn a_refused_lease_is_reported_and_logged_without_touching_the_target() {
        // The logger is process-global; this is the only test in the lib binary that installs one.
        log::set_logger(&Capture).expect("no other logger in the lib test binary");
        log::set_max_level(log::LevelFilter::Warn);

        let dir = tempfile::tempdir().expect("tempdir");
        let pool = DbPool::open(&dir.path().join("workpot.db")).expect("db");
        let target = dir.path().join("clones/lease-logged");
        let rec = record(&target.display().to_string());
        let mut config = Config::default();
        config.remotes.push(RemoteSource {
            name: "acme".into(),
            provider: crate::domain::config::RemoteProvider::Gitlab,
            host: Some("git.example.com".into()),
            path: "acme".into(),
            clone_root: dir.path().join("clones"),
            clone_policy: ClonePolicy::Auto,
            prune_removed: false,
            include_archived: true,
            protocol: None,
        });

        let _held = CloneLease::acquire(&rec).expect("another clone is running");
        let err = clone_remote_repo(&pool, &config, &NoApi, &rec, Occasion::Request)
            .expect_err("lease conflict");

        assert!(
            matches!(&err, WorkpotError::InvalidInput(m) if m.contains("already in progress")),
            "{err:?}"
        );
        assert!(
            !target.exists(),
            "a refused clone must not touch the target"
        );
        let warned = WARNINGS.lock().expect("warnings");
        let lines: Vec<_> = warned
            .iter()
            .filter(|l| l.contains("acme/api") && l.contains("already in progress"))
            .collect();
        assert_eq!(lines.len(), 1, "{warned:?}");
        assert!(lines[0].contains("(source acme) failed"), "{lines:?}");
    }
}
