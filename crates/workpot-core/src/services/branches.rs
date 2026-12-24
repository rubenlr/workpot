//! Branch listing for one catalog location: tracking kind, ahead/behind, checked-out and hidden
//! flags, in display order. Entry point for callers: [`crate::AppState::list_branches`].

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use git2::{Branch, BranchType, ErrorCode, Repository};
use serde::{Deserialize, Serialize};

use crate::error::{Result, WorkpotError};
use crate::infra::git::{self, BranchKind, BranchRef};

/// Tip time of a branch without a readable commit (sorts last in its group).
const NO_TIP_TIME: i64 = i64::MIN;

/// Where a branch exists. Variant order is the display order of the groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchTracking {
    LocalOnly,
    LocalRemote,
    RemoteOnly,
}

/// One row of the branch list. `name` is the short name, without the remote prefix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BranchListItem {
    pub name: String,
    pub checked_out: bool,
    pub tracking: BranchTracking,
    /// `None` when the branch has no upstream or the counts cannot be read.
    pub ahead: Option<i64>,
    pub behind: Option<i64>,
    pub hidden: bool,
}

/// List the branches of the repo at `repo_path`: local only, then local with remote, then remote
/// only; newest tip first inside each group, then by name.
///
/// `catalog_refs` are the persisted `branches` rows. When there are none (never synced), the
/// branches are read from the repo itself. Names in `hidden` are flagged, not removed.
pub(crate) fn list_branches(
    repo_path: &Path,
    catalog_refs: &[BranchRef],
    hidden: &HashSet<String>,
) -> Result<Vec<BranchListItem>> {
    let git_unavailable = |e: git2::Error| {
        log::warn!("cannot read branches of {}: {e}", repo_path.display());
        WorkpotError::GitUnavailable(repo_path.to_path_buf())
    };
    let opened = RepoSnapshot::open(repo_path).map_err(git_unavailable);
    if catalog_refs.is_empty() {
        let snapshot = opened?;
        let tracking_by_name = snapshot.tracking_by_name().map_err(git_unavailable)?;
        return Ok(sorted_items(Some(&snapshot), tracking_by_name, hidden));
    }
    let snapshot = opened.ok(); // failure logged above; the catalog still has the names
    Ok(sorted_items(
        snapshot.as_ref(),
        catalog_tracking(catalog_refs),
        hidden,
    ))
}

/// Without a `snapshot` (the repo does not open), only names, tracking and hidden flags are
/// known.
fn sorted_items(
    snapshot: Option<&RepoSnapshot>,
    tracking_by_name: HashMap<String, BranchTracking>,
    hidden: &HashSet<String>,
) -> Vec<BranchListItem> {
    let mut items: Vec<BranchListItem> = tracking_by_name
        .into_iter()
        .map(|(name, tracking)| {
            let (ahead, behind) = match (snapshot, tracking) {
                (Some(snapshot), BranchTracking::LocalRemote) => snapshot.ahead_behind(&name),
                _ => (None, None),
            };
            BranchListItem {
                checked_out: snapshot.is_some_and(|s| s.current.as_ref() == Some(&name)),
                tracking,
                ahead,
                behind,
                hidden: hidden.contains(&name),
                name,
            }
        })
        .collect();
    items.sort_by_cached_key(|item| {
        let tip_time = snapshot.map_or(NO_TIP_TIME, |s| s.tip_time(&item.name, item.tracking));
        (item.tracking, Reverse(tip_time), item.name.clone())
    });
    items
}

/// Tracking kind by name for persisted rows: a name that is both local and remote is tracked.
fn catalog_tracking(refs: &[BranchRef]) -> HashMap<String, BranchTracking> {
    let mut tracking_by_name = HashMap::new();
    for branch in refs {
        let found = match branch.kind {
            BranchKind::Local => BranchTracking::LocalOnly,
            BranchKind::Remote => BranchTracking::RemoteOnly,
        };
        tracking_by_name
            .entry(branch.name.clone())
            .and_modify(|tracking| {
                if *tracking != found {
                    *tracking = BranchTracking::LocalRemote;
                }
            })
            .or_insert(found);
    }
    tracking_by_name
}

/// An open repo plus what every row needs from it, read once.
struct RepoSnapshot {
    repo: Repository,
    /// Checked-out branch; `None` on a detached or unborn HEAD.
    current: Option<String>,
    /// Newest tip time by short name over all remotes.
    remote_tip_times: HashMap<String, i64>,
}

impl RepoSnapshot {
    fn open(repo_path: &Path) -> std::result::Result<Self, git2::Error> {
        let repo = Repository::open(repo_path)?;
        let current = current_branch_name(&repo);
        let remote_tip_times = remote_tip_times(&repo);
        Ok(Self {
            repo,
            current,
            remote_tip_times,
        })
    }

    /// Every branch in the repo. A local branch counts as tracked only when an upstream is
    /// configured and resolves, not when a remote merely has the same name.
    fn tracking_by_name(
        &self,
    ) -> std::result::Result<HashMap<String, BranchTracking>, git2::Error> {
        let mut tracking_by_name: HashMap<String, BranchTracking> = self
            .remote_tip_times
            .keys()
            .map(|name| (name.clone(), BranchTracking::RemoteOnly))
            .collect();
        for branch in self.repo.branches(Some(BranchType::Local))? {
            let (branch, _) = branch?;
            let Some(name) = branch.name()? else {
                continue;
            };
            let tracking = if branch.upstream().is_ok() {
                BranchTracking::LocalRemote
            } else {
                BranchTracking::LocalOnly
            };
            tracking_by_name.insert(name.to_string(), tracking);
        }
        Ok(tracking_by_name)
    }

    /// `(None, None)` without an upstream, which is normal for a catalog row whose name exists
    /// both locally and on a remote.
    fn ahead_behind(&self, name: &str) -> (Option<i64>, Option<i64>) {
        self.repo
            .find_branch(name, BranchType::Local)
            .and_then(|branch| git::branch_ahead_behind(&self.repo, &branch))
            .unwrap_or_else(|e| {
                log::warn!(
                    "cannot count ahead/behind of {name} in {}: {e}",
                    self.repo.path().display()
                );
                (None, None)
            })
    }

    /// `NO_TIP_TIME` when the catalog names a branch that the repo no longer has.
    fn tip_time(&self, name: &str, tracking: BranchTracking) -> i64 {
        match tracking {
            BranchTracking::LocalOnly | BranchTracking::LocalRemote => self
                .repo
                .find_branch(name, BranchType::Local)
                .map_or(NO_TIP_TIME, |branch| commit_time(&self.repo, &branch)),
            BranchTracking::RemoteOnly => self
                .remote_tip_times
                .get(name)
                .copied()
                .unwrap_or(NO_TIP_TIME),
        }
    }
}

fn current_branch_name(repo: &Repository) -> Option<String> {
    match repo.head() {
        Ok(head) if head.is_branch() => head.shorthand().ok().map(str::to_string),
        Ok(_) => None,
        Err(e) if e.code() == ErrorCode::UnbornBranch => None,
        Err(e) => {
            log::warn!("cannot read HEAD of {}: {e}", repo.path().display());
            None
        }
    }
}

/// A remote branch that cannot be read is logged and left out, so it never hides the others.
fn remote_tip_times(repo: &Repository) -> HashMap<String, i64> {
    let mut newest_by_name = HashMap::new();
    let branches = match repo.branches(Some(BranchType::Remote)) {
        Ok(branches) => branches,
        Err(e) => {
            log::warn!(
                "cannot read remote branches of {}: {e}",
                repo.path().display()
            );
            return newest_by_name;
        }
    };
    for branch in branches {
        let read = branch.and_then(|(branch, _)| {
            if let Some(name) = branch.name()?.and_then(remote_short_name) {
                let newest = newest_by_name
                    .entry(name.to_string())
                    .or_insert(NO_TIP_TIME);
                *newest = commit_time(repo, &branch).max(*newest);
            }
            Ok(())
        });
        if let Err(e) = read {
            log::warn!("skipping a remote branch of {}: {e}", repo.path().display());
        }
    }
    newest_by_name
}

/// `origin/feature/x` → `feature/x`; `None` for a remote's `HEAD` pointer.
fn remote_short_name(full_name: &str) -> Option<&str> {
    if full_name.ends_with("/HEAD") {
        return None;
    }
    full_name.split_once('/').map(|(_, short_name)| short_name)
}

/// Commit time of the branch tip, in seconds since the epoch.
fn commit_time(repo: &Repository, branch: &Branch<'_>) -> i64 {
    let Some(oid) = branch.get().target() else {
        return NO_TIP_TIME;
    };
    match repo.find_commit(oid) {
        Ok(commit) => commit.time().seconds(),
        Err(e) => {
            log::warn!(
                "cannot read branch tip {oid} in {}: {e}",
                repo.path().display()
            );
            NO_TIP_TIME
        }
    }
}
