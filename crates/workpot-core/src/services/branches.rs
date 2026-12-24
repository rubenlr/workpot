//! Branch listing for one catalog location: tracking kind, ahead/behind, checked-out and hidden
//! flags, in display order. Entry point for callers: [`crate::AppState::list_branches`].

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use git2::{Branch, BranchType, Repository};

use crate::error::{Result, WorkpotError};
use crate::infra::git::{self, BranchKind, BranchRef};

/// Tip time of a branch without a readable commit (sorts last in its group).
const NO_TIP_TIME: i64 = i64::MIN;

/// Where a branch exists. Variant order is the display order of the groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BranchTracking {
    LocalOnly,
    LocalRemote,
    RemoteOnly,
}

/// One row of the branch list. `name` is the short name, without the remote prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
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
pub fn list_branches(
    repo_path: &Path,
    catalog_refs: &[BranchRef],
    hidden: &HashSet<String>,
) -> Result<Vec<BranchListItem>> {
    if catalog_refs.is_empty() {
        list_from_git(repo_path, hidden)
    } else {
        Ok(list_from_catalog(repo_path, catalog_refs, hidden))
    }
}

/// Read the branches from the repo. Local branches count as tracked only when an upstream is
/// configured and resolves.
fn list_from_git(repo_path: &Path, hidden: &HashSet<String>) -> Result<Vec<BranchListItem>> {
    let git_unavailable = |e: git2::Error| {
        log::warn!("cannot list branches of {}: {e}", repo_path.display());
        WorkpotError::GitUnavailable(repo_path.to_path_buf())
    };
    let repo = Repository::open(repo_path).map_err(git_unavailable)?;
    let remote_tips = remote_tip_times(&repo);
    let mut tracking_by_name: HashMap<String, BranchTracking> = remote_tips
        .keys()
        .map(|name| (name.clone(), BranchTracking::RemoteOnly))
        .collect();
    tracking_by_name.extend(local_branch_tracking(&repo).map_err(git_unavailable)?);
    Ok(build_items(
        Some(&repo),
        &remote_tips,
        tracking_by_name,
        hidden,
    ))
}

/// Take the branches from the catalog. The repo, when it opens, adds the checked-out flag,
/// ahead/behind and tip times.
fn list_from_catalog(
    repo_path: &Path,
    refs: &[BranchRef],
    hidden: &HashSet<String>,
) -> Vec<BranchListItem> {
    let repo = Repository::open(repo_path)
        .inspect_err(|e| {
            log::warn!(
                "listing branches of {} from the catalog only: {e}",
                repo_path.display()
            );
        })
        .ok();
    let remote_tips = repo.as_ref().map(remote_tip_times).unwrap_or_default();
    build_items(repo.as_ref(), &remote_tips, catalog_tracking(refs), hidden)
}

fn build_items(
    repo: Option<&Repository>,
    remote_tips: &HashMap<String, i64>,
    tracking_by_name: HashMap<String, BranchTracking>,
    hidden: &HashSet<String>,
) -> Vec<BranchListItem> {
    let current = repo.and_then(current_branch_name);
    let mut items: Vec<BranchListItem> = tracking_by_name
        .into_iter()
        .map(|(name, tracking)| {
            let (ahead, behind) = match (repo, tracking) {
                (Some(repo), BranchTracking::LocalRemote) => ahead_behind(repo, &name),
                _ => (None, None),
            };
            BranchListItem {
                checked_out: current.as_ref() == Some(&name),
                tracking,
                ahead,
                behind,
                hidden: hidden.contains(&name),
                name,
            }
        })
        .collect();
    items.sort_by_cached_key(|item| {
        let tip_time = match (repo, item.tracking) {
            (Some(repo), BranchTracking::LocalOnly | BranchTracking::LocalRemote) => {
                local_tip_time(repo, &item.name)
            }
            _ => remote_tips.get(&item.name).copied().unwrap_or(NO_TIP_TIME),
        };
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

fn local_branch_tracking(
    repo: &Repository,
) -> std::result::Result<HashMap<String, BranchTracking>, git2::Error> {
    let mut tracking_by_name = HashMap::new();
    for branch in repo.branches(Some(BranchType::Local))? {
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

/// Newest tip time by short name over all remotes. A remote branch that cannot be read is logged
/// and left out, so it never hides the local branches.
fn remote_tip_times(repo: &Repository) -> HashMap<String, i64> {
    let mut tip_times = HashMap::new();
    let branches = match repo.branches(Some(BranchType::Remote)) {
        Ok(branches) => branches,
        Err(e) => {
            log::warn!(
                "cannot read remote branches of {}: {e}",
                repo.path().display()
            );
            return tip_times;
        }
    };
    for branch in branches {
        let read = branch.and_then(|(branch, _)| {
            if let Some(short_name) = branch.name()?.and_then(remote_short_name) {
                let tip_time = tip_time(repo, &branch);
                tip_times
                    .entry(short_name.to_string())
                    .and_modify(|newest: &mut i64| *newest = tip_time.max(*newest))
                    .or_insert(tip_time);
            }
            Ok(())
        });
        if let Err(e) = read {
            log::warn!("skipping a remote branch of {}: {e}", repo.path().display());
        }
    }
    tip_times
}

/// `origin/feature/x` → `feature/x`; `None` for a remote's `HEAD` pointer.
fn remote_short_name(full_name: &str) -> Option<&str> {
    if full_name.ends_with("/HEAD") {
        return None;
    }
    full_name.split_once('/').map(|(_, short_name)| short_name)
}

/// `NO_TIP_TIME` when the catalog names a branch that the repo no longer has.
fn local_tip_time(repo: &Repository, name: &str) -> i64 {
    repo.find_branch(name, BranchType::Local)
        .map_or(NO_TIP_TIME, |branch| tip_time(repo, &branch))
}

fn tip_time(repo: &Repository, branch: &Branch<'_>) -> i64 {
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

/// `(None, None)` without an upstream, which is normal for a catalog row whose name exists both
/// locally and on a remote.
fn ahead_behind(repo: &Repository, name: &str) -> (Option<i64>, Option<i64>) {
    repo.find_branch(name, BranchType::Local)
        .and_then(|branch| git::branch_ahead_behind(repo, &branch))
        .unwrap_or_else(|e| {
            log::warn!(
                "cannot count ahead/behind of {name} in {}: {e}",
                repo.path().display()
            );
            (None, None)
        })
}

/// Short name of the checked-out branch; `None` on a detached or unborn HEAD.
fn current_branch_name(repo: &Repository) -> Option<String> {
    repo.head()
        .ok()
        .filter(|head| head.is_branch())
        .and_then(|head| head.shorthand().ok().map(str::to_string))
}
