//! Invented merge requests, and a host that answers with them.

#![allow(dead_code)]

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use workpot_core::AppState;
use workpot_core::domain::config::{GitProtocol, RemoteHost, RemoteProvider, RemoteSource};
use workpot_core::domain::merge_request::{
    Approval, Author, MergeRequestInfo, MergeRequestOutcome, MergeRequestState, MergeStatus,
    OpenMergeRequests, PipelineState, ProjectRef, Roles,
};
use workpot_core::infra::remote_provider::{RemoteApi, RemoteError, RemoteRepoInfo, Wanted};

pub const HOST: &str = "git.example.com";

pub fn host() -> RemoteHost {
    RemoteHost {
        provider: RemoteProvider::Gitlab,
        host: HOST.into(),
    }
}

pub fn project(path: &str) -> ProjectRef {
    ProjectRef {
        path: path.into(),
        web_url: Some(format!("https://{HOST}/{path}")),
    }
}

/// Written by the user, `me`, approved by Jane, and free to merge.
pub fn merge_request(number: u64) -> MergeRequestInfo {
    MergeRequestInfo {
        host: host(),
        target_project: project("acme/platform"),
        number,
        title: format!("ABC-{number} Add a cache"),
        web_url: format!("https://{HOST}/acme/platform/-/merge_requests/{number}"),
        state: MergeRequestState::Open,
        draft: Some(false),
        source_branch: format!("ABC-{number}-cache"),
        target_branch: Some("main".into()),
        source_project: Some(project("acme/platform")),
        head_commit: Some("1".repeat(40)),
        author: Some(Author {
            username: "me".into(),
            bot: Some(false),
        }),
        roles: Roles::AUTHOR,
        approval: Approval {
            approved: Some(true),
            required: Some(1),
            left: Some(0),
            approved_by: Some(vec!["jane".into()]),
        },
        changes_requested: Some(false),
        own_review: None,
        pipeline: Some(PipelineState::Success),
        pipeline_url: None,
        merge_status: Some(MergeStatus::Mergeable),
        conflicts: Some(false),
        open_discussions: None,
        updated_at: Some(1_000),
        merged_at: None,
    }
}

/// A complete answer.
pub fn open(merge_requests: impl IntoIterator<Item = MergeRequestInfo>) -> OpenMergeRequests {
    OpenMergeRequests {
        user: "me".into(),
        merge_requests: merge_requests.into_iter().collect(),
        incomplete: None,
    }
}

pub fn outcome(state: MergeRequestState) -> MergeRequestOutcome {
    let is = |other| (state == other).then_some(2_000);
    MergeRequestOutcome {
        merged_at: is(MergeRequestState::Merged),
        closed_at: is(MergeRequestState::Closed),
        updated_at: Some(2_000),
        state,
    }
}

type Hook = Box<dyn Fn() + Send + Sync>;

/// Gives the prepared answers in order, and the outcome that is set for a number. Asking for
/// anything else is an error of the test.
#[derive(Default)]
pub struct FakeHost {
    answers: Mutex<VecDeque<Result<OpenMergeRequests, RemoteError>>>,
    outcomes: Mutex<BTreeMap<u64, Result<MergeRequestOutcome, RemoteError>>>,
    looked_up: Mutex<Vec<u64>>,
    while_asked: Mutex<Option<Hook>>,
}

impl FakeHost {
    pub fn answers(&self, answer: Result<OpenMergeRequests, RemoteError>) {
        self.answers.lock().expect("answers").push_back(answer);
    }

    pub fn has(&self, number: u64, outcome: Result<MergeRequestOutcome, RemoteError>) {
        let mut outcomes = self.outcomes.lock().expect("outcomes");
        outcomes.insert(number, outcome);
    }

    /// The numbers that were looked up since the last call.
    pub fn take_looked_up(&self) -> Vec<u64> {
        std::mem::take(&mut self.looked_up.lock().expect("looked up"))
    }

    /// Runs during every request.
    pub fn while_asked(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.while_asked.lock().expect("hook") = Some(Box::new(hook));
    }

    fn run_hook(&self) {
        if let Some(hook) = &*self.while_asked.lock().expect("hook") {
            hook();
        }
    }
}

impl RemoteApi for FakeHost {
    fn list_repos(
        &self,
        _: &RemoteSource,
        _: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
        unreachable!("only merge requests are asked for")
    }

    fn repo_exists(&self, _: &RemoteSource, _: &str, _: Wanted<'_>) -> Result<bool, RemoteError> {
        unreachable!("only merge requests are asked for")
    }

    fn cli_git_protocol(&self, _: &RemoteSource) -> Option<GitProtocol> {
        None
    }

    fn has_login(&self, asked: &RemoteHost, _: bool, _: Wanted<'_>) -> Result<bool, RemoteError> {
        Ok(*asked == host())
    }

    fn open_merge_requests(
        &self,
        _: &RemoteHost,
        _: Wanted<'_>,
    ) -> Result<OpenMergeRequests, RemoteError> {
        self.run_hook();
        let answer = self.answers.lock().expect("answers").pop_front();
        answer.expect("one request too many")
    }

    fn merge_request_outcome(
        &self,
        _: &RemoteHost,
        _: &str,
        number: u64,
        _: Wanted<'_>,
    ) -> Result<MergeRequestOutcome, RemoteError> {
        self.run_hook();
        self.looked_up.lock().expect("looked up").push(number);
        let outcomes = self.outcomes.lock().expect("outcomes");
        outcomes.get(&number).cloned().expect("not to be looked up")
    }
}

/// A service on an empty catalog in `dir`, which must not fetch.
pub fn open_state(dir: &Path, api: Arc<FakeHost>) -> AppState {
    let config = dir.join("config.toml");
    if !config.exists() {
        std::fs::write(&config, "fetch = \"\"\n").expect("config");
    }
    AppState::open_with_paths(config, dir.join("workpot.db"))
        .expect("open")
        .with_remote_api(api)
}
