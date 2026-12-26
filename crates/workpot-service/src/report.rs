//! What commands print with `--json`. `docs/json-output.md` is the contract for it.
//!
//! A key is never left out: what is not known is `null`. Repos have types of their own here, so
//! that a new field of the catalog does not become a part of the contract by accident.

use crate::protocol::{
    MergeRequest, MergeRequestHost, MergeRequestList, NotificationStatus, Problem, SyncStatus,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use workpot_core::services::catalog_status::RepoCounts;
use workpot_core::services::remote_catalog::RemoteRepoRecord;
use workpot_core::services::repo_priority::SectionedRepos;
use workpot_core::{RepoRecord, printable};

/// Changes when a key goes away or gets another meaning, not when one is added.
const SCHEMA: u32 = 1;

#[derive(Serialize)]
struct Versioned<T> {
    schema: u32,
    #[serde(flatten)]
    report: T,
}

fn to_json(report: impl Serialize) -> serde_json::Result<String> {
    serde_json::to_string_pretty(&Versioned {
        schema: SCHEMA,
        report,
    })
}

/// For `workpot mrs --json`.
pub fn merge_requests_json(list: &MergeRequestList) -> serde_json::Result<String> {
    to_json(list)
}

/// The MRs of a list that have a checkout in the repo at `path` of the catalog, each with the first
/// of these checkouts.
pub fn merge_requests_of<'a>(
    merge_requests: &'a [MergeRequest],
    path: &'a Path,
) -> impl Iterator<Item = (&'a MergeRequest, &'a Path)> {
    merge_requests.iter().filter_map(move |merge_request| {
        let checkouts = &merge_request.checkouts;
        let checkout = checkouts
            .iter()
            .find(|checkout| checkout.repo.as_deref() == Some(path))?;
        Some((merge_request, checkout.path.as_path()))
    })
}

/// For `workpot list --json` and `workpot search --json`. Without `merge_requests`, nobody knows
/// them.
pub fn repos_json(
    repos: &SectionedRepos,
    uncloned: &[RemoteRepoRecord],
    merge_requests: Option<&[MergeRequest]>,
) -> serde_json::Result<String> {
    let sections = [
        ("pinned", &repos.pinned),
        ("dirty", &repos.dirty),
        ("recent", &repos.recent),
        ("rest", &repos.rest),
    ];
    to_json(Repos {
        repos: sections
            .iter()
            .flat_map(|(section, repos)| {
                let repos = repos.iter();
                repos.map(|repo| Repo::new(section, repo, merge_requests))
            })
            .collect(),
        uncloned: uncloned.iter().map(UnclonedRepo::new).collect(),
    })
}

#[derive(Serialize)]
struct Repos<'a> {
    repos: Vec<Repo<'a>>,
    uncloned: Vec<UnclonedRepo<'a>>,
}

#[derive(Serialize)]
struct Repo<'a> {
    section: &'static str,
    path: &'a Path,
    name: &'a str,
    alias: Option<&'a str>,
    source: &'a str,
    branch: Option<&'a str>,
    is_dirty: Option<bool>,
    ahead: Option<i64>,
    behind: Option<i64>,
    git_error: Option<String>,
    git_refreshed_at: Option<i64>,
    registered_at: i64,
    last_opened_at: Option<i64>,
    tags: &'a [String],
    note: Option<&'a str>,
    merge_requests: Option<Vec<RepoMergeRequest<'a>>>,
}

/// The rest about it is in the output of `workpot mrs --json`, by its URL.
#[derive(Serialize)]
struct RepoMergeRequest<'a> {
    reference: &'a str,
    status: &'a str,
    web_url: &'a str,
    checkout: &'a Path,
}

impl<'a> Repo<'a> {
    fn new(
        section: &'static str,
        repo: &'a RepoRecord,
        merge_requests: Option<&'a [MergeRequest]>,
    ) -> Self {
        let of_repo = |merge_requests| {
            merge_requests_of(merge_requests, &repo.path)
                .map(|(merge_request, checkout)| RepoMergeRequest {
                    reference: &merge_request.reference,
                    status: &merge_request.status,
                    web_url: &merge_request.web_url,
                    checkout,
                })
                .collect()
        };
        Self {
            section,
            path: &repo.path,
            name: &repo.name,
            alias: repo.alias.as_deref(),
            source: &repo.source,
            branch: repo.branch.as_deref(),
            is_dirty: repo.is_dirty,
            ahead: repo.ahead,
            behind: repo.behind,
            git_error: repo.git_state_error.as_deref().map(printable),
            git_refreshed_at: repo.git_refreshed_at,
            registered_at: repo.registered_at,
            last_opened_at: repo.last_opened_at,
            tags: &repo.tags,
            note: repo.notes.as_deref(),
            merge_requests: merge_requests.map(of_repo),
        }
    }
}

#[derive(Serialize)]
struct UnclonedRepo<'a> {
    remote: &'a str,
    full_path: &'a str,
    name: &'a str,
    clone_path: &'a Path,
    web_url: Option<String>,
    ssh_url: Option<String>,
    https_url: Option<String>,
    default_branch: Option<&'a str>,
    is_archived: bool,
    description: Option<&'a str>,
    first_seen_at: i64,
    last_seen_at: i64,
}

impl<'a> UnclonedRepo<'a> {
    fn new(repo: &'a RemoteRepoRecord) -> Self {
        let url = |url: &Option<String>| url.as_deref().map(printable);
        Self {
            remote: &repo.source_id,
            full_path: &repo.full_path,
            name: &repo.name,
            clone_path: &repo.clone_path,
            web_url: url(&repo.web_url),
            ssh_url: url(&repo.ssh_url),
            https_url: url(&repo.https_url),
            default_branch: repo.default_branch.as_deref(),
            is_archived: repo.archived,
            description: repo.description.as_deref(),
            first_seen_at: repo.first_seen_at,
            last_seen_at: repo.last_seen_at,
        }
    }
}

/// What `workpot status` shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusReport {
    pub service: ServiceReport,
    /// `None` when no service has told it, like `catalog`.
    pub sync: Option<SyncStatus>,
    pub catalog: Option<RepoCounts>,
    pub merge_request_hosts: Option<Vec<MergeRequestHost>>,
    pub notifications: Option<NotificationStatus>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ServiceReport {
    pub state: ServiceState,
    pub socket: PathBuf,
    pub version: Option<String>,
    pub protocol: Option<u32>,
    pub pid: Option<u32>,
    pub started_at: Option<i64>,
    pub uptime_seconds: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceState {
    /// It answers, maybe in another version than the command understands.
    Running,
    NotRunning,
    /// It has the catalog but does not listen on the socket: it is starting or stopping, or it
    /// listens on another one.
    NotListening,
    /// It gives no proper answer in time.
    Unresponsive,
    /// The command may not or cannot connect, so it cannot tell.
    Unreachable,
}

impl StatusReport {
    pub fn to_json(&self) -> serde_json::Result<String> {
        to_json(self)
    }
}
