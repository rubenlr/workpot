//! Tells clients about the MRs of the user.

use super::failure::Failure;
use super::{Outcome, Wanted, reply};
use crate::protocol::{MergeRequest, MergeRequestCheckout, MergeRequestList};
use crate::server::Shared;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use workpot_core::services::merge_requests::MergeRequestEntry;
use workpot_core::services::mr_matching::Checkout;
use workpot_core::services::mr_status::MrStatus;
use workpot_core::{RepoRecord, printable};

pub(super) fn refresh(shared: &Shared, wanted: Wanted<'_>) -> Outcome {
    // First, or this would leave out a remote source that the user has added a moment ago.
    if let Err(e) = shared.state().reload_config() {
        log::warn!("polling with the configuration from before: {e}");
    }
    shared.background.mrs.refresh(shared, wanted)?;
    list(shared)
}

/// Leaves out what is merged or closed, and hosts that the user has nothing to do with any more.
pub(super) fn list(shared: &Shared) -> Outcome {
    let hosts = shared.background.mrs.describe_hosts(shared).or_fail()?;
    let names: HashSet<&str> = hosts.iter().map(|host| host.host.as_str()).collect();
    let (mut entries, repos) = {
        let state = shared.state();
        let entries = state.merge_requests().or_fail()?;
        (entries, state.list_repos().or_fail()?)
    };
    entries.retain(|entry| names.contains(entry.merge_request.info.host.host.as_str()));
    let repos = RepoIndex::new(&repos);
    let mut listed: Vec<(MrStatus, MergeRequest)> = entries
        .iter()
        .filter_map(|entry| Some((entry.status?, describe(entry, &repos)?)))
        .collect();
    // The rest is in the order of host, project and number already.
    listed.sort_by_key(|(status, merge_request)| {
        (
            merge_request.is_from_dependency_bot,
            rank(*status),
            Reverse(merge_request.updated_at),
        )
    });
    reply(&MergeRequestList {
        merge_requests: listed.into_iter().map(|(_, listed)| listed).collect(),
        hosts,
    })
}

fn rank(status: MrStatus) -> u8 {
    match status {
        MrStatus::NeedsYou => 0,
        MrStatus::Failing => 1,
        MrStatus::Ready => 2,
        MrStatus::Waiting => 3,
        MrStatus::Draft => 4,
    }
}

/// `None` for one that is not open.
fn describe(entry: &MergeRequestEntry, repos: &RepoIndex<'_>) -> Option<MergeRequest> {
    let info = &entry.merge_request.info;
    Some(MergeRequest {
        status: entry.status?.as_str().to_string(),
        reference: info.reference(),
        title: info.title.clone(),
        web_url: printable(&info.web_url),
        host: info.host.host.clone(),
        provider: info.host.provider.as_str().to_string(),
        project: info.target_project.path.clone(),
        number: info.number,
        source_branch: info.source_branch.clone(),
        target_branch: info.target_branch.clone(),
        author: info.author.as_ref().map(|author| author.username.clone()),
        is_author: info.roles.author,
        is_assignee: info.roles.assignee,
        is_reviewer: info.roles.reviewer,
        is_from_dependency_bot: info.is_from_dependency_bot(),
        checkouts: entry
            .checkouts
            .iter()
            .map(|checkout| MergeRequestCheckout {
                path: checkout.path.clone(),
                repo: repos.repo_of(checkout),
            })
            .collect(),
        updated_at: info.updated_at,
        fetched_at: entry.merge_request.fetched_at,
    })
}

/// Finds the repo of the catalog that a checkout belongs to. A linked worktree may not be in the
/// catalog itself.
struct RepoIndex<'a> {
    paths: HashSet<&'a Path>,
    by_git_dir: HashMap<&'a Path, &'a Path>,
}

impl<'a> RepoIndex<'a> {
    fn new(repos: &'a [RepoRecord]) -> Self {
        let mut by_git_dir = HashMap::new();
        for repo in repos {
            by_git_dir
                .entry(Path::new(&repo.git_common_dir))
                .or_insert(repo.path.as_path());
        }
        Self {
            paths: repos.iter().map(|repo| repo.path.as_path()).collect(),
            by_git_dir,
        }
    }

    fn repo_of(&self, checkout: &Checkout) -> Option<PathBuf> {
        let path = self.paths.get(checkout.path.as_path());
        path.or_else(|| self.by_git_dir.get(checkout.git_common_dir.as_path()))
            .map(|path| path.to_path_buf())
    }
}
