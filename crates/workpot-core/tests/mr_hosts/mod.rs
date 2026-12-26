//! Fake `gh` and `glab` that answer with invented merge requests.

#![allow(dead_code)]

pub mod github;
pub mod gitlab;

use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Mutex;
use workpot_core::domain::config::{RemoteHost, RemoteProvider};
use workpot_core::domain::merge_request::{MergeRequestOutcome, OpenMergeRequests};
use workpot_core::infra::remote_provider::{
    CommandOutput, CommandRunner, GhGlabProvider, RemoteApi, RemoteError, Wanted,
};

/// 2026-01-02T03:04:05Z.
pub const UPDATED_AT: i64 = 1_767_323_045;

pub type Output = std::io::Result<CommandOutput>;

/// Gives the prepared answers in order, and keeps the arguments of each call.
pub struct Cli {
    pub host: RemoteHost,
    answers: Mutex<VecDeque<Output>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Cli {
    pub fn new(host: RemoteHost, answers: impl IntoIterator<Item = Output>) -> Self {
        Self {
            host,
            answers: Mutex::new(answers.into_iter().collect()),
            calls: Mutex::default(),
        }
    }

    pub fn read(&self) -> Result<OpenMergeRequests, RemoteError> {
        GhGlabProvider::with_runner(self).open_merge_requests(&self.host, &|| true)
    }

    pub fn outcome(&self) -> Result<MergeRequestOutcome, RemoteError> {
        let provider = GhGlabProvider::with_runner(self);
        provider.merge_request_outcome(&self.host, "acme/platform", 42, &|| true)
    }

    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("calls").clone()
    }

    /// Variables of a call, all but the query.
    pub fn variables(&self, call: usize) -> Vec<String> {
        let args = &self.calls()[call];
        let is_flag = |arg: &&String| *arg == "-f" || *arg == "-F";
        args.iter()
            .filter(|arg| !is_flag(arg))
            .skip(4)
            .filter(|arg| !arg.starts_with("query="))
            .cloned()
            .collect()
    }
}

impl CommandRunner for &Cli {
    fn run(&self, program: &str, args: &[String], _: Wanted<'_>) -> Output {
        let expected = match self.host.provider {
            RemoteProvider::Github => "gh",
            RemoteProvider::Gitlab => "glab",
        };
        assert_eq!(program, expected);
        self.calls.lock().expect("calls").push(args.to_vec());
        let answer = self.answers.lock().expect("answers").pop_front();
        answer.expect("one call too many")
    }
}

pub fn answer(body: Value) -> Output {
    Ok(CommandOutput {
        success: true,
        stdout: body.to_string(),
        stderr: String::new(),
    })
}

pub fn failure(stdout: &str, stderr: &str) -> Output {
    Ok(CommandOutput {
        success: false,
        stdout: stdout.into(),
        stderr: stderr.into(),
    })
}

/// `node` with other values for some fields.
pub fn with(mut node: Value, changes: Value) -> Value {
    let fields = node.as_object_mut().expect("object");
    for (key, value) in changes.as_object().expect("object") {
        fields.insert(key.clone(), value.clone());
    }
    node
}

pub fn kind(error: &RemoteError) -> &'static str {
    match error {
        RemoteError::CliMissing { .. } => "cli missing",
        RemoteError::NotAuthenticated { .. } => "no login",
        RemoteError::Unreachable { .. } => "unreachable",
        RemoteError::RateLimited { .. } => "rate limited",
        RemoteError::Failed(_) => "failed",
        RemoteError::NotFound(_) => "not found",
    }
}
