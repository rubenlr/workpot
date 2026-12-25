//! `workpot sync --prune-local`: safe-only deletion of local clones whose upstream repo no longer
//! exists. Runs only as a part of a sync that the user has started with that option.
//!
//! A clone is deleted only when **all** hold; otherwise it is kept and shown as
//! "removed upstream" in the UI:
//! - the repo is absent from a complete listing **and** a direct per-repo lookup, by a logged-in
//!   user on the host that had the repo, returns 404
//! - the clone's `origin` is that repo
//! - the clone is a plain (non-bare) checkout under the source's `clone_root` with no linked
//!   worktrees
//! - no tracked changes, none that git was told not to look for, no untracked files, no stash, and
//!   no merge/rebase/cherry-pick/revert in progress or conflicted files
//! - every local branch has an upstream and nothing ahead of it, and every ref is on a
//!   remote-tracking ref
//! - HEAD is not detached at a commit missing from every remote-tracking ref, and no local tag
//!   points at such a commit
//! - the repo has no submodules (conservative: `.gitmodules` or a non-empty `.git/modules`), and
//!   no folder in it is another repo
//!
//! Git-ignored files (build output, local `.env`) are removed along with the clone.

use crate::domain::config::RemoteSource;
use crate::domain::normalize_remote_url;
use crate::error::{Result, WorkpotError};
use crate::infra::db::DbPool;
use crate::infra::git;
use crate::infra::remote_provider::RemoteApi;
use crate::infra::repo_turn::RepoTurn;
use crate::infra::unattended::printable;
use crate::services::catalog;
use crate::services::remote_catalog::{self, RemoteRepoRecord};
use crate::services::remote_catalog_store::mark_present;
use git2::Repository;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;

/// Every clone of a repo that its host does not list any more.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneReport {
    /// Paths of the clones that this run has deleted.
    pub deleted: Vec<String>,
    /// Paths of clones whose folder was not there any more. Only the catalog has forgotten them.
    #[serde(default)]
    pub missing: Vec<String>,
    pub kept: Vec<KeptClone>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptClone {
    pub path: String,
    pub reason: String,
}

impl PruneReport {
    pub fn is_empty(&self) -> bool {
        self.deleted.is_empty() && self.missing.is_empty() && self.kept.is_empty()
    }

    fn keep(&mut self, path: String, reason: &str) {
        let reason = printable(reason);
        self.kept.push(KeptClone { path, reason });
    }

    pub(crate) fn append(&mut self, mut other: Self) {
        self.deleted.append(&mut other.deleted);
        self.missing.append(&mut other.missing);
        self.kept.append(&mut other.kept);
    }
}

impl fmt::Display for PruneReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("no local clone of a deleted repo");
        }
        let deleted = self
            .deleted
            .iter()
            .map(|path| format!("deleted: {}", on_one_line(path)));
        let missing = self.missing.iter().map(|path| {
            let path = on_one_line(path);
            format!("missing: {path} (there was no folder to delete; removed from the catalog)")
        });
        let kept = self.kept.iter().map(|clone| {
            let (path, reason) = (on_one_line(&clone.path), on_one_line(&clone.reason));
            format!("kept: {path} ({reason})")
        });
        f.write_str(
            &deleted
                .chain(missing)
                .chain(kept)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
}

/// Names of folders and texts of programs must not control the terminal, or look like another line
/// of the report.
fn on_one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            line.extend(c.escape_default());
        } else {
            line.push(c);
        }
    }
    line
}

/// Tells whether clones of a source may still be deleted: the user has not changed it meanwhile
/// and still waits for the result. A sync without one of these deletes nothing.
pub(crate) type MayDelete<'a> = &'a dyn Fn(&RemoteSource) -> bool;

/// The name of the host in `url`, without the port.
fn host_name(url: &str) -> Option<String> {
    let normalized = normalize_remote_url(url)?;
    let host = normalized.split('/').next()?;
    let name = host.split(':').next()?;
    (!name.is_empty()).then(|| name.to_ascii_lowercase())
}

/// The user can have pointed `source` to another host. That one knows nothing about the repo, so
/// its 404 says nothing either.
fn host_blocker(source: &RemoteSource, record: &RemoteRepoRecord) -> Option<String> {
    let asked = host_name(&format!("https://{}/", source.effective_host()));
    let listed_by = record.web_url.as_deref().and_then(host_name);
    if asked.is_some() && asked == listed_by {
        return None;
    }
    Some(format!(
        "it is not known to be a repo of {}",
        source.effective_host()
    ))
}

/// A clone of a fork can have the deleted repo as a second remote.
fn origin_blocker(canonical: &Path, record: &RemoteRepoRecord) -> Result<Option<String>> {
    let remotes = git::list_remotes(canonical)?;
    let is_deleted_repo = |remote: &git::RemoteConfig| {
        normalize_remote_url(&remote.url).as_deref() == Some(&record.url_normalized)
    };
    let is_its_clone = match remotes.iter().find(|remote| remote.name == "origin") {
        Some(origin) => is_deleted_repo(origin),
        None => remotes.iter().any(is_deleted_repo),
    };
    Ok((!is_its_clone).then(|| "it is a clone of another repo".into()))
}

/// Why `local` may NOT be deleted, or `None` when it is safe.
fn deletion_blocker(
    local: &Path,
    clone_root: &Path,
    record: &RemoteRepoRecord,
) -> Result<Option<String>> {
    let canonical = local
        .canonicalize()
        .map_err(|e| WorkpotError::InvalidPath(format!("{}: {e}", local.display())))?;
    let root = clone_root
        .canonicalize()
        .map_err(|e| WorkpotError::InvalidPath(format!("{}: {e}", clone_root.display())))?;
    if let Some(reason) = placement_blocker(&canonical, &root)? {
        return Ok(Some(reason));
    }
    if let Some(reason) = origin_blocker(&canonical, record)? {
        return Ok(Some(reason));
    }
    repo_state_blocker(&canonical)
}

/// Layout checks: the clone must be a plain, standalone checkout strictly under `root`.
fn placement_blocker(canonical: &Path, root: &Path) -> Result<Option<String>> {
    if canonical == root || !canonical.starts_with(root) {
        return Ok(Some("outside the source clone_root".into()));
    }
    if catalog::is_bare_repo(canonical) || !catalog::is_git_worktree(canonical) {
        return Ok(Some("not a plain checkout (bare layout)".into()));
    }
    if !canonical.join(".git").is_dir() {
        return Ok(Some("linked worktree, not a standalone clone".into()));
    }
    let worktrees = git::list_worktrees(canonical)?;
    if !worktrees.paths.is_empty() {
        return Ok(Some("has linked worktrees".into()));
    }
    if worktrees.unreadable > 0 {
        log::warn!(
            "prune: {} linked worktree entr(ies) of {} could not be read; keeping",
            worktrees.unreadable,
            canonical.display()
        );
        return Ok(Some("could not read linked worktree entries".into()));
    }
    Ok(None)
}

/// Content checks: nothing uncommitted, untracked, stashed, or unpushed would be lost.
fn repo_state_blocker(canonical: &Path) -> Result<Option<String>> {
    // First, because it can take long, and the user can edit a file meanwhile.
    if let Some(reason) = inner_repo_blocker(canonical) {
        return Ok(Some(reason));
    }
    let repo = Repository::open(canonical)
        .map_err(|_| WorkpotError::GitUnavailable(canonical.to_path_buf()))?;
    let dirty = git::detect_dirty(&repo).unwrap_or_else(|e| {
        log::warn!(
            "prune: dirty check failed for {}: {e}; treating as dirty",
            canonical.display()
        );
        true
    });
    if dirty {
        return Ok(Some("uncommitted changes".into()));
    }
    let untracked = git::has_untracked(&repo).unwrap_or_else(|e| {
        log::warn!(
            "prune: untracked check failed for {}: {e}; treating as untracked",
            canonical.display()
        );
        true
    });
    if untracked {
        return Ok(Some("untracked files".into()));
    }
    let hides_changes = git::hides_changes(&repo).unwrap_or_else(|e| {
        log::warn!(
            "prune: index check failed for {}: {e}; keeping",
            canonical.display()
        );
        true
    });
    if hides_changes {
        return Ok(Some(
            "git was told not to look for changes of some files (sparse checkout, skip-worktree or \
             assume-unchanged)"
                .into(),
        ));
    }
    match git::unfinished_operation_or_conflicts(&repo) {
        Ok(None) => {}
        Ok(Some(reason)) => return Ok(Some(reason)),
        Err(e) => {
            log::warn!(
                "prune: operation/conflict check failed for {}: {e}; keeping",
                canonical.display()
            );
            return Ok(Some(
                "could not verify no merge/rebase is in progress".into(),
            ));
        }
    }
    drop(repo);
    if git::has_stash(canonical)? {
        return Ok(Some("stash entries".into()));
    }
    if let Some(reason) = branch_sync_blocker(canonical)? {
        return Ok(Some(reason));
    }
    Ok(unpushed_refs_blocker(canonical).or_else(|| submodule_blocker(canonical)))
}

fn branch_sync_blocker(canonical: &Path) -> Result<Option<String>> {
    Ok(match git::check_all_branches_synced(canonical)? {
        None => None,
        Some(git::SyncBlocker::NoUpstream { branch }) => {
            Some(format!("branch {branch} has no upstream"))
        }
        Some(git::SyncBlocker::UnpushedCommits { branch, count }) => {
            Some(format!("branch {branch} has {count} unpushed commit(s)"))
        }
        Some(git::SyncBlocker::NonUtf8BranchName) => Some("non-UTF-8 branch name".into()),
    })
}

/// Detached-HEAD commits and refs not contained in any remote-tracking ref. Failing to
/// determine one keeps the clone.
fn unpushed_refs_blocker(canonical: &Path) -> Option<String> {
    match git::has_unpushed_detached_head(canonical) {
        Ok(true) => return Some("detached HEAD at a commit not on any remote branch".into()),
        Ok(false) => {}
        Err(e) => {
            log::warn!(
                "prune: detached-HEAD check failed for {}: {e}; keeping",
                canonical.display()
            );
            return Some("could not verify detached HEAD is pushed".into());
        }
    }
    match git::find_unpushed_tag(canonical) {
        Ok(None) => {}
        Ok(Some(tag)) => return Some(format!("local tag {tag} is not on any remote branch")),
        Err(e) => {
            log::warn!(
                "prune: tag check failed for {}: {e}; keeping",
                canonical.display()
            );
            return Some("could not verify local tags are pushed".into());
        }
    }
    match git::find_unpushed_branch(canonical) {
        Ok(None) => {}
        Ok(Some(branch)) => return Some(format!("branch {branch} is not on any remote branch")),
        Err(e) => {
            log::warn!(
                "prune: branch check failed for {}: {e}; keeping",
                canonical.display()
            );
            return Some("could not verify local branches are pushed".into());
        }
    }
    match git::find_unpushed_other_ref(canonical) {
        Ok(None) => None,
        Ok(Some(name)) => Some(format!("ref {name} is not on any remote branch")),
        Err(e) => {
            log::warn!(
                "prune: ref check failed for {}: {e}; keeping",
                canonical.display()
            );
            Some("could not verify other refs are pushed".into())
        }
    }
}

fn inner_repo_blocker(canonical: &Path) -> Option<String> {
    match git::find_inner_repo(canonical) {
        Ok(None) => None,
        Ok(Some(inner)) => {
            let inner = inner.strip_prefix(canonical).unwrap_or(&inner);
            Some(format!("another repo is inside it: {}", inner.display()))
        }
        Err(e) => {
            log::warn!(
                "prune: search for inner repos failed for {}: {e}; keeping",
                canonical.display()
            );
            Some("could not verify that no other repo is inside it".into())
        }
    }
}

fn submodule_blocker(canonical: &Path) -> Option<String> {
    match git::has_submodules(canonical) {
        Ok(false) => None,
        Ok(true) => Some("has submodules".into()),
        Err(e) => {
            log::warn!(
                "prune: submodule check failed for {}: {e}; keeping",
                canonical.display()
            );
            Some("could not verify submodules".into())
        }
    }
}

/// Clones of `source` whose repo is marked as gone.
fn candidates(pool: &DbPool, source: &RemoteSource) -> Result<Vec<(RemoteRepoRecord, String)>> {
    let mut rows = pool.with_read(remote_catalog::list_gone_cloned)?;
    rows.retain(|(record, _)| record.source_id == source.name);
    Ok(rows)
}

/// The report for a source whose repos could not be listed, so that nothing is deleted.
pub(crate) fn keep_all(pool: &DbPool, source: &RemoteSource) -> Result<PruneReport> {
    let mut report = PruneReport::default();
    for (_, local) in candidates(pool, source)? {
        report.keep(local, "the repos of its remote source could not be listed");
    }
    Ok(report)
}

/// Delete the clones of `source` whose repo is gone, right after a complete listing. `is_current`
/// tells right before a deletion whether the user still has `source` configured like this, and the
/// sync is still wanted. Fails only before the first deletion.
pub fn prune_source(
    pool: &DbPool,
    api: &dyn RemoteApi,
    source: &RemoteSource,
    is_current: &dyn Fn() -> bool,
) -> Result<PruneReport> {
    let mut report = PruneReport::default();
    for (record, local) in candidates(pool, source)? {
        match prune_one(pool, api, source, &record, &local, is_current) {
            Ok(Pruned::Deleted) => report.deleted.push(local),
            Ok(Pruned::Missing) => report.missing.push(local),
            Ok(Pruned::Kept(reason)) => {
                log::info!("prune {}: keeping {local}: {reason}", source.name);
                report.keep(local, &reason);
            }
            Err(e) => {
                log::warn!("prune {}: keeping {local}: {e}", source.name);
                report.keep(local, &e.to_string());
            }
        }
    }
    Ok(report)
}

enum Pruned {
    Deleted,
    Missing,
    Kept(String),
}

fn prune_one(
    pool: &DbPool,
    api: &dyn RemoteApi,
    source: &RemoteSource,
    record: &RemoteRepoRecord,
    local: &str,
    is_current: &dyn Fn() -> bool,
) -> Result<Pruned> {
    if let Some(reason) = host_blocker(source, record) {
        return Ok(Pruned::Kept(reason));
    }
    // Confirm with the host; a transient/API error must never lead to deletion.
    if api.repo_exists(source, &record.full_path, is_current)? {
        pool.with_write(|conn| mark_present(conn, &record.source_id, &record.full_path))?;
        return Ok(Pruned::Kept("still exists upstream".into()));
    }

    let local_path = Path::new(local);
    let Some(_turn) = RepoTurn::take_if_free(local_path) else {
        return Ok(Pruned::Kept("it is just being changed".into()));
    };
    let _folders = pool.lock_folders();
    let clone_root = source.resolved_clone_root();
    if !local_path.try_exists()? {
        // On a disk that is not mounted, the clone still exists.
        if !clone_root
            .canonicalize()
            .is_ok_and(|root| local_path.starts_with(root))
        {
            return Ok(Pruned::Kept(
                "its folder is missing, and not under a clone_root that is there".into(),
            ));
        }
        // Already gone from disk; just drop the catalog row.
        delete_location(pool, local)?;
        return Ok(Pruned::Missing);
    }
    if let Some(reason) = deletion_blocker(local_path, &clone_root, record)? {
        return Ok(Pruned::Kept(reason));
    }
    if !is_current() {
        return Ok(Pruned::Kept(
            "its remote source was changed meanwhile, or the sync was given up".into(),
        ));
    }
    if !is_cataloged(pool, local)? {
        return Ok(Pruned::Kept(
            "the user removed it from the catalog meanwhile".into(),
        ));
    }
    std::fs::remove_dir_all(local_path).map_err(|e| {
        WorkpotError::Io(std::io::Error::new(
            e.kind(),
            format!("it could not be deleted, or only a part of it: {e}"),
        ))
    })?;
    if let Err(e) = delete_location(pool, local) {
        // The folder is gone, and the user must be told so. The next local sync removes the row.
        log::warn!("prune: {local} is deleted, but still in the catalog: {e}");
    }
    log::info!("pruned {local} (removed upstream: {})", record.full_path);
    Ok(Pruned::Deleted)
}

fn is_cataloged(pool: &DbPool, local: &str) -> Result<bool> {
    match pool.with_read(|conn| catalog::get_repo_by_path(conn, local)) {
        Ok(_) => Ok(true),
        Err(WorkpotError::NotFound(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

fn delete_location(pool: &DbPool, local: &str) -> Result<()> {
    pool.with_write(|conn| {
        conn.execute("DELETE FROM locations WHERE path = ?1", params![local])?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::config::{ClonePolicy, RemoteProvider};
    use crate::services::remote_catalog::RemoteState;
    use crate::testing::git_cmd;
    use std::path::PathBuf;

    fn git(dir: &Path, args: &[&str]) {
        let output = git_cmd()
            .args(["-c", "user.name=T", "-c", "user.email=t@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Canonical temp dir (macOS `/var` is a symlink) with a `root` subdirectory.
    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path().canonicalize().expect("canonicalize");
        let root = base.join("root");
        std::fs::create_dir_all(&root).expect("root");
        (dir, base, root)
    }

    fn init_repo(path: &Path) {
        std::fs::create_dir_all(path).expect("repo dir");
        git(path, &["init", "-q", "-b", "main"]);
        git(path, &["commit", "--allow-empty", "-q", "-m", "seed"]);
    }

    fn record() -> RemoteRepoRecord {
        RemoteRepoRecord {
            source_id: "acme".into(),
            full_path: "acme/api".into(),
            name: "api".into(),
            web_url: Some("https://git.example.com/acme/api".into()),
            ssh_url: None,
            https_url: None,
            url_normalized: "git.example.com/acme/api".into(),
            default_branch: None,
            archived: false,
            description: None,
            clone_path: "/x/api".into(),
            state: RemoteState::Gone,
            first_seen_at: 0,
            last_seen_at: 0,
        }
    }

    fn source_on(host: Option<&str>) -> RemoteSource {
        RemoteSource {
            name: "acme".into(),
            provider: RemoteProvider::Gitlab,
            host: host.map(str::to_string),
            path: "acme".into(),
            clone_root: "/x".into(),
            clone_policy: ClonePolicy::Manual,
            include_archived: true,
            protocol: None,
        }
    }

    #[test]
    fn only_the_host_that_had_the_repo_can_say_that_it_is_gone() {
        let blocker = |host: Option<&str>, web_url: Option<&str>| {
            let record = RemoteRepoRecord {
                web_url: web_url.map(str::to_string),
                ..record()
            };
            host_blocker(&source_on(host), &record)
        };
        let page = Some("https://git.example.com/acme/api");
        for host in ["git.example.com", "GIT.example.com", "git.example.com:8443"] {
            assert_eq!(blocker(Some(host), page), None, "{host}");
        }
        let on_port = Some("https://git.example.com:8443/acme/api");
        assert_eq!(blocker(Some("git.example.com"), on_port), None);
        let public = Some("https://gitlab.com/acme/api");
        assert_eq!(blocker(None, public), None);
        for (host, web_url) in [
            (Some("new.example.com"), page),
            (Some("example.com"), page),
            (None, page),
            (Some("git.example.com"), None),
            (Some("git.example.com"), Some("")),
        ] {
            assert!(blocker(host, web_url).is_some(), "{host:?} {web_url:?}");
        }
    }

    #[test]
    fn origin_must_be_the_deleted_repo() {
        const DELETED: &str = "git@git.example.com:acme/api.git";
        const FORK: &str = "https://git.example.com/me/api.git";
        let (_dir, _base, root) = fixture();
        for (name, remotes, is_its_clone) in [
            ("own", &[("origin", DELETED)][..], true),
            ("fork", &[("origin", FORK), ("upstream", DELETED)], false),
            ("backup", &[("backup", FORK), ("origin", DELETED)], true),
            ("renamed", &[("acme", DELETED)], true),
            ("other", &[("acme", FORK)], false),
            ("none", &[], false),
        ] {
            let repo = root.join(name);
            init_repo(&repo);
            for (remote, url) in remotes {
                git(&repo, &["remote", "add", remote, url]);
            }
            let blocker = origin_blocker(&repo, &record()).expect("remotes");
            assert_eq!(blocker.is_none(), is_its_clone, "{name}: {blocker:?}");
        }
    }

    #[test]
    fn report_has_a_line_for_every_clone_and_no_passwords() {
        let mut report = PruneReport::default();
        assert_eq!(report.to_string(), "no local clone of a deleted repo");
        report.deleted.push("/x/a".into());
        report.keep(
            "/x/b".into(),
            "no \u{1b}[31mhttps://me:hunter2@git.example.com/b",
        );
        assert_eq!(
            report.to_string(),
            "deleted: /x/a\nkept: /x/b (no https://***@git.example.com/b)"
        );
    }

    #[test]
    fn report_shows_names_that_look_like_a_line_of_it_on_one_line() {
        let mut report = PruneReport::default();
        report.deleted.push("/x/a\u{1b}[2K\ndeleted: /x/b".into());
        report.keep("/x/c\rdeleted: /x/d".into(), "no\ndeleted: /x/e");
        assert_eq!(
            report.to_string(),
            "deleted: /x/a\\u{1b}[2K\\ndeleted: /x/b\n\
             kept: /x/c\\rdeleted: /x/d (no\\ndeleted: /x/e)"
        );
    }

    fn reason(canonical: &Path, root: &Path) -> Option<String> {
        placement_blocker(canonical, root).expect("placement")
    }

    #[test]
    fn placement_accepts_a_standalone_clone_under_the_root() {
        let (_dir, _base, root) = fixture();
        let repo = root.join("web");
        init_repo(&repo);
        assert_eq!(reason(&repo, &root), None);
    }

    #[test]
    fn placement_rejects_the_root_itself_and_paths_outside_it() {
        let (_dir, base, root) = fixture();
        init_repo(&root);
        let elsewhere = base.join("elsewhere");
        init_repo(&elsewhere);
        // A sibling whose name merely starts with the root's name is outside, too.
        let sibling = base.join("root-sibling");
        init_repo(&sibling);

        for outside in [&root, &elsewhere, &sibling] {
            assert_eq!(
                reason(outside, &root).as_deref(),
                Some("outside the source clone_root"),
                "{}",
                outside.display()
            );
        }
    }

    #[test]
    fn placement_rejects_bare_repos_and_plain_directories() {
        let (_dir, _base, root) = fixture();
        let bare = root.join("web.git");
        std::fs::create_dir_all(&bare).expect("bare dir");
        git(&bare, &["init", "--bare", "-q"]);
        let plain = root.join("not-a-repo");
        std::fs::create_dir_all(&plain).expect("plain dir");

        for path in [&bare, &plain] {
            assert_eq!(
                reason(path, &root).as_deref(),
                Some("not a plain checkout (bare layout)"),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn placement_rejects_a_linked_worktree_checkout() {
        let (_dir, base, root) = fixture();
        let main = base.join("main-repo");
        init_repo(&main);
        let linked = root.join("wt");
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                &linked.display().to_string(),
            ],
        );
        assert!(linked.join(".git").is_file());
        assert_eq!(
            reason(&linked, &root).as_deref(),
            Some("linked worktree, not a standalone clone")
        );
    }

    #[test]
    fn placement_rejects_a_clone_that_has_linked_worktrees() {
        let (_dir, base, root) = fixture();
        let repo = root.join("web");
        init_repo(&repo);
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                &base.join("wt").display().to_string(),
            ],
        );
        assert_eq!(
            reason(&repo, &root).as_deref(),
            Some("has linked worktrees")
        );
    }

    #[test]
    fn deletion_blocker_reports_unreadable_paths_instead_of_deleting() {
        let (_dir, base, root) = fixture();
        let err = deletion_blocker(&base.join("missing"), &root, &record()).expect_err("missing");
        assert!(matches!(err, WorkpotError::InvalidPath(_)), "{err:?}");
    }
}
