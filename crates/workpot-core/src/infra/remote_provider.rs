//! Remote catalog listing through the `gh` / `glab` CLIs (no tokens handled by Workpot).

mod cli_text;
mod github_mrs;
mod gitlab_mrs;
mod graphql;
mod mr_lists;
mod mr_queries;

pub(crate) use cli_text::safe_text;

use crate::domain::config::{GitProtocol, RemoteHost, RemoteProvider, RemoteSource};
use crate::domain::merge_request::{MergeRequestOutcome, OpenMergeRequests};
use crate::infra::unattended::{self, Patience};
use serde_json::Value;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use thiserror::Error;

/// Longer than listing thousands of repos takes. Ends a call whose connection is dead.
const TIME_LIMIT: Duration = Duration::from_secs(5 * 60);

const PER_PAGE: &str = "per_page=100";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRepoInfo {
    /// Full path on the host, e.g. `acme/platform/api`.
    pub full_path: String,
    pub name: String,
    pub web_url: Option<String>,
    pub ssh_url: Option<String>,
    pub https_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    pub description: Option<String>,
}

/// Texts from a CLI or a host in here are safe to log, to store and to show.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RemoteError {
    #[error("`{cli}` CLI not found; install it and run `{cli} auth login`")]
    CliMissing { cli: String },
    #[error("not authenticated for {host} — run `{cli} auth login --hostname {host}`")]
    NotAuthenticated { cli: String, host: String },
    /// No connection. Says nothing about the login or the repos.
    #[error("{host} cannot be reached: {detail}")]
    Unreachable { host: String, detail: String },
    /// The host wants fewer requests. A later one works without any action of the user.
    #[error("{host} limits the number of requests: {detail}")]
    RateLimited { host: String, detail: String },
    #[error("not found: {0}")]
    NotFound(String),
    #[error("remote request failed: {0}")]
    Failed(String),
}

impl RemoteError {
    pub fn kind(&self) -> RemoteErrorKind {
        match self {
            Self::CliMissing { .. } => RemoteErrorKind::CliMissing,
            Self::NotAuthenticated { .. } => RemoteErrorKind::NoLogin,
            Self::Unreachable { .. } => RemoteErrorKind::Unreachable,
            Self::RateLimited { .. } => RemoteErrorKind::RateLimited,
            Self::NotFound(_) | Self::Failed(_) => RemoteErrorKind::Failed,
        }
    }
}

/// What a [`RemoteError`] means for the next attempt. Without texts, so that it can be stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteErrorKind {
    CliMissing,
    NoLogin,
    Unreachable,
    RateLimited,
    Failed,
}

impl RemoteErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CliMissing => "cli_missing",
            Self::NoLogin => "no_login",
            Self::Unreachable => "unreachable",
            Self::RateLimited => "rate_limited",
            Self::Failed => "failed",
        }
    }

    /// A name that is not known here was written by a newer version.
    pub(crate) fn parse(name: &str) -> Self {
        [
            Self::CliMissing,
            Self::NoLogin,
            Self::Unreachable,
            Self::RateLimited,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == name)
        .unwrap_or(Self::Failed)
    }
}

/// Can hold a token when a CLI was asked for one. Never log it.
#[derive(Clone)]
pub struct CommandOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Asked again and again while a call runs. The call ends early, with an error, once it says no.
pub type Wanted<'a> = &'a dyn Fn() -> bool;

/// Process boundary so tests never spawn `gh` / `glab`.
pub trait CommandRunner: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[String],
        wanted: Wanted<'_>,
    ) -> std::io::Result<CommandOutput>;

    /// An environment variable that the program gets. Empty ones count as not set.
    fn variable(&self, _name: &str) -> Option<String> {
        None
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(
        &self,
        program: &str,
        args: &[String],
        wanted: Wanted<'_>,
    ) -> std::io::Result<CommandOutput> {
        let resolved = resolve_cli(program);
        log::debug!("remote provider: {resolved} {}", args.join(" "));
        let mut command = Command::new(&resolved);
        unattended::forbid_questions(&mut command);
        command
            .args(args)
            .env("NO_COLOR", "1")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("GLAB_CHECK_UPDATE", "false")
            // Otherwise `glab` sends usage data to a host with every command, also with those that
            // only read its configuration.
            .env("GLAB_SEND_TELEMETRY", "false")
            .env("GH_TELEMETRY", "false");
        let patience = Patience {
            limit: TIME_LIMIT,
            wanted,
        };
        let output = unattended::output_within(command, patience)?;
        Ok(CommandOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }

    fn variable(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|value| !value.is_empty())
    }
}

/// A service that launchd or systemd starts has a minimal PATH; probe the usual install locations first.
pub(crate) fn resolve_cli(program: &str) -> String {
    find_cli(program, |name| std::env::var_os(name).map(PathBuf::from))
}

/// With `WORKPOT_CLI_DIR` (a directory holding `gh` / `glab`), look nowhere else; used by tests.
fn find_cli(program: &str, folder: impl Fn(&str) -> Option<PathBuf>) -> String {
    if let Some(only) = folder("WORKPOT_CLI_DIR") {
        return only.join(program).display().to_string();
    }
    let home = folder("HOME");
    let in_home = |path: &str| home.as_ref().map(|home| home.join(path));
    let data = folder("XDG_DATA_HOME").or_else(|| in_home(".local/share"));
    let mise = folder("MISE_DATA_DIR").or_else(|| data.map(|data| data.join("mise")));
    let path = folder("PATH").unwrap_or_default();
    let in_path: Vec<PathBuf> = std::env::split_paths(&path).collect();
    let usual = [
        Some(PathBuf::from("/opt/homebrew/bin")),
        Some(PathBuf::from("/usr/local/bin")),
        in_home(".local/bin"),
        Some(PathBuf::from("/home/linuxbrew/.linuxbrew/bin")),
    ];
    // Last, because a shim can be there for a program that is only set up for some folders.
    let shims = mise.map(|mise| mise.join("shims"));
    let folders = usual.into_iter().flatten().chain(in_path).chain(shims);
    folders
        .map(|folder| folder.join(program))
        .find(|candidate| candidate.is_file())
        .map_or_else(
            || program.to_string(),
            |candidate| candidate.display().to_string(),
        )
}

/// Provider operations the remote catalog needs.
pub trait RemoteApi: Send + Sync {
    /// Every repo under the source (GitLab: subgroups included). Archived repos are always
    /// returned so archiving is never mistaken for removal.
    fn list_repos(
        &self,
        source: &RemoteSource,
        wanted: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError>;

    /// `Ok(false)` only when the host confirms to a logged-in user that the repo does not exist
    /// (HTTP 404).
    fn repo_exists(
        &self,
        source: &RemoteSource,
        full_path: &str,
        wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError>;

    /// Transport configured in the CLI for the source's host (`git_protocol`).
    fn cli_git_protocol(&self, source: &RemoteSource) -> Option<GitProtocol>;

    /// Whether the CLI has a login for `host`. Found out without contacting any host, so the login
    /// can turn out to be too old.
    ///
    /// A token in an environment variable does not name its host, and must not get to another one.
    /// It counts only for the host that the user has named beside it. Without that, it counts for
    /// the public host, and for one that the user has set up in the CLI or, as `is_configured`
    /// says, in the configuration.
    fn has_login(
        &self,
        _host: &RemoteHost,
        _is_configured: bool,
        _wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError> {
        Ok(false)
    }

    /// The open MRs that the logged-in user wrote, is assigned to or is asked to review.
    ///
    /// Check [`OpenMergeRequests::is_complete`] before concluding anything from a missing one.
    fn open_merge_requests(
        &self,
        host: &RemoteHost,
        _wanted: Wanted<'_>,
    ) -> Result<OpenMergeRequests, RemoteError> {
        Err(no_merge_requests(host))
    }

    /// What became of one MR, by the project that it merges into and its number.
    ///
    /// [`RemoteError::NotFound`] means that the MR or its project was deleted, or that the project
    /// was moved or is hidden from the user. It does not mean "closed".
    fn merge_request_outcome(
        &self,
        host: &RemoteHost,
        _project: &str,
        _number: u64,
        _wanted: Wanted<'_>,
    ) -> Result<MergeRequestOutcome, RemoteError> {
        Err(no_merge_requests(host))
    }
}

/// For implementations of [`RemoteApi`] that only know repos.
fn no_merge_requests(host: &RemoteHost) -> RemoteError {
    RemoteError::Failed(format!("merge requests of {} cannot be read", host.host))
}

pub struct GhGlabProvider<R: CommandRunner = SystemRunner> {
    runner: R,
}

impl GhGlabProvider<SystemRunner> {
    pub fn system() -> Self {
        Self {
            runner: SystemRunner,
        }
    }
}

impl<R: CommandRunner> GhGlabProvider<R> {
    pub fn with_runner(runner: R) -> Self {
        Self { runner }
    }

    /// A value of the CLI's own configuration, `None` when there is none. Contacts no host.
    ///
    /// The value can be a token. It must not get into an error or the log.
    fn configured(
        &self,
        host: &RemoteHost,
        key: &str,
        wanted: Wanted<'_>,
    ) -> Result<Option<String>, RemoteError> {
        let args = ["config", "get", key, "--host", &host.host].map(String::from);
        let output = self.run(host.provider.cli(), &host.host, &args, wanted)?;
        let value = output.stdout.trim();
        Ok((output.success && !value.is_empty()).then(|| value.to_string()))
    }

    fn has_variable(&self, names: &[&str]) -> bool {
        names
            .iter()
            .any(|name| self.runner.variable(name).is_some())
    }

    /// Whether the token in a variable may go to `host`. When one of the variables `names` has a
    /// host, by itself or in a URL, the token is for that one only. Else it depends on whether the
    /// user has dealings with `host`.
    fn is_token_for(&self, names: &[&str], host: &str, is_known: bool) -> bool {
        let named: Vec<String> = names
            .iter()
            .filter_map(|name| self.runner.variable(name))
            .collect();
        if named.is_empty() {
            return is_known;
        }
        named.iter().any(|value| {
            let address = value.split_once("://").map_or(&**value, |(_, rest)| rest);
            let name = address.split('/').next().unwrap_or(address);
            name.eq_ignore_ascii_case(host)
        })
    }

    fn api(
        &self,
        source: &RemoteSource,
        endpoint: &str,
        paginate: bool,
        wanted: Wanted<'_>,
    ) -> Result<String, RemoteError> {
        let cli = source.provider.cli();
        let host = source.effective_host();
        let mut args: Vec<String> = vec!["api".into(), "--hostname".into(), host.into()];
        if paginate {
            args.push("--paginate".into());
        }
        args.push(endpoint.to_string());
        let output = self.run(cli, host, &args, wanted)?;
        if output.success {
            return Ok(output.stdout);
        }
        Err(classify_failure(
            cli,
            host,
            endpoint,
            &output.stderr,
            &output.stdout,
        ))
    }

    fn run(
        &self,
        cli: &str,
        host: &str,
        args: &[String],
        wanted: Wanted<'_>,
    ) -> Result<CommandOutput, RemoteError> {
        self.runner
            .run(cli, args, wanted)
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => RemoteError::CliMissing { cli: cli.into() },
                ErrorKind::TimedOut => RemoteError::Unreachable {
                    host: host.into(),
                    detail: format!("{cli}: {e}"),
                },
                _ => RemoteError::Failed(format!("failed to run {cli}: {e}")),
            })
    }

    /// `gh auth status` would contact the host, and `gh auth token` can renew the login there. But
    /// `gh` writes down who is logged in, wherever the token is, and `gh auth logout` removes that.
    fn has_github_login(
        &self,
        host: &RemoteHost,
        is_configured: bool,
        wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError> {
        // Also tells whether there is a `gh`, whatever the variables say.
        let has_user = self.configured(host, "user", wanted)?.is_some();
        let name = host.host.to_ascii_lowercase();
        // `gh` sends the first two to every public host, and the others to every other one. It
        // prefers them to a login of its own.
        let is_public = RemoteProvider::of_public_host(&name) == Some(RemoteProvider::Github);
        let tokens = if is_public {
            ["GH_TOKEN", "GITHUB_TOKEN"]
        } else {
            ["GH_ENTERPRISE_TOKEN", "GITHUB_ENTERPRISE_TOKEN"]
        };
        if name == "github.com" || !self.has_variable(&tokens) {
            return Ok(has_user || self.has_variable(&tokens));
        }
        Ok(self.is_token_for(&["GH_HOST"], &name, has_user || is_configured))
    }

    /// `glab auth status` would contact the host. `glab` keeps the name of the user after a logout,
    /// so only the token tells. It comes from the file, the keyring or a variable.
    fn has_gitlab_login(
        &self,
        host: &RemoteHost,
        is_configured: bool,
        wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError> {
        if self.configured(host, "token", wanted)?.is_none() {
            return Ok(false);
        }
        let tokens = ["GITLAB_TOKEN", "GITLAB_ACCESS_TOKEN", "OAUTH_TOKEN"];
        if !self.has_variable(&tokens) {
            return Ok(true);
        }
        // `glab` sends such a token also to gitlab.com and to all hosts in its configuration, and
        // older versions to any host. It prefers it to a login of its own.
        let is_known = is_configured
            || host.host.eq_ignore_ascii_case("gitlab.com")
            || self.configured(host, "user", wanted)?.is_some();
        let names = ["GITLAB_HOST", "GITLAB_URI", "GL_HOST"];
        Ok(self.is_token_for(&names, &host.host, is_known))
    }

    fn ask_graphql(
        &self,
        host: &RemoteHost,
        query: &str,
        variables: &[graphql::Variable<'_>],
        wanted: Wanted<'_>,
    ) -> Result<graphql::Answer, RemoteError> {
        let cli = host.provider.cli();
        let args = graphql::arguments(host, query, variables);
        let output = self.run(cli, &host.host, &args, wanted)?;
        graphql::read_answer(cli, host, &output)
    }

    fn list_github(
        &self,
        source: &RemoteSource,
        wanted: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
        let path = source.trimmed_path();
        let org = format!("orgs/{path}/repos?{PER_PAGE}&type=all");
        let stdout = match self.api(source, &org, true, wanted) {
            Ok(out) => out,
            Err(RemoteError::NotFound(_)) => {
                let user = format!("users/{path}/repos?{PER_PAGE}&type=owner");
                self.api(source, &user, true, wanted)?
            }
            Err(e) => return Err(e),
        };
        parse_github_repos(&stdout)
    }

    fn list_gitlab(
        &self,
        source: &RemoteSource,
        wanted: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
        let group = url_encode_path(source.trimmed_path());
        let endpoint =
            format!("groups/{group}/projects?include_subgroups=true&with_shared=false&{PER_PAGE}");
        let stdout = self.api(source, &endpoint, true, wanted)?;
        parse_gitlab_projects(&stdout)
    }
}

impl<R: CommandRunner> RemoteApi for GhGlabProvider<R> {
    fn list_repos(
        &self,
        source: &RemoteSource,
        wanted: Wanted<'_>,
    ) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
        match source.provider {
            RemoteProvider::Github => self.list_github(source, wanted),
            RemoteProvider::Gitlab => self.list_gitlab(source, wanted),
        }
    }

    fn repo_exists(
        &self,
        source: &RemoteSource,
        full_path: &str,
        wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError> {
        let endpoint = match source.provider {
            RemoteProvider::Github => format!("repos/{full_path}"),
            RemoteProvider::Gitlab => format!("projects/{}", url_encode_path(full_path)),
        };
        match self.api(source, &endpoint, false, wanted) {
            Ok(_) => Ok(true),
            // `glab` also asks without a login. Hosts then answer 404 for every private repo, and
            // list only the public ones.
            Err(RemoteError::NotFound(_)) => {
                self.api(source, "user", false, wanted)?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    fn cli_git_protocol(&self, source: &RemoteSource) -> Option<GitProtocol> {
        let cli = source.provider.cli();
        let args: Vec<String> = vec![
            "config".into(),
            "get".into(),
            "git_protocol".into(),
            "--host".into(),
            source.effective_host().into(),
        ];
        let output = match self.runner.run(cli, &args, &|| true) {
            Ok(output) => output,
            Err(e) => {
                log::warn!("remote provider: `{cli} config get git_protocol` failed: {e}");
                return None;
            }
        };
        if !output.success {
            return None;
        }
        GitProtocol::parse(output.stdout.trim())
    }

    fn has_login(
        &self,
        host: &RemoteHost,
        is_configured: bool,
        wanted: Wanted<'_>,
    ) -> Result<bool, RemoteError> {
        match host.provider {
            RemoteProvider::Github => self.has_github_login(host, is_configured, wanted),
            RemoteProvider::Gitlab => self.has_gitlab_login(host, is_configured, wanted),
        }
    }

    fn open_merge_requests(
        &self,
        host: &RemoteHost,
        wanted: Wanted<'_>,
    ) -> Result<OpenMergeRequests, RemoteError> {
        let ask = |query: &str, variables: &[graphql::Variable<'_>]| {
            self.ask_graphql(host, query, variables, wanted)
        };
        match host.provider {
            RemoteProvider::Gitlab => gitlab_mrs::open_merge_requests(host, &ask),
            RemoteProvider::Github => github_mrs::open_merge_requests(host, &ask),
        }
    }

    fn merge_request_outcome(
        &self,
        host: &RemoteHost,
        project: &str,
        number: u64,
        wanted: Wanted<'_>,
    ) -> Result<MergeRequestOutcome, RemoteError> {
        let ask = |query: &str, variables: &[graphql::Variable<'_>]| {
            self.ask_graphql(host, query, variables, wanted)
        };
        match host.provider {
            RemoteProvider::Gitlab => {
                gitlab_mrs::merge_request_outcome(host, project, number, &ask)
            }
            RemoteProvider::Github => github_mrs::merge_request_outcome(project, number, &ask),
        }
    }
}

/// What the network code of `gh` and `glab` says when there is no connection, for example without
/// the VPN. Also while they renew a login.
const UNREACHABLE: [&str; 18] = [
    "dial tcp",
    "no such host",
    "connection refused",
    "connection reset by peer",
    "network is unreachable",
    "network is down",
    "host is down",
    "no route to host",
    "i/o timeout",
    "tls handshake timeout",
    "context deadline exceeded",
    "client.timeout exceeded",
    "could not resolve host",
    "error connecting to",
    // A proxy, or the login page of a public network, answers instead of the host.
    "proxy authentication required",
    "network authentication required",
    "http 407",
    "http 511",
];

/// GitHub sends HTTP 403 for it, so it has to be recognized before a missing login.
const RATE_LIMITED: [&str; 5] = [
    "429 too many requests",
    "http 429",
    "rate limit exceeded",
    "rate limit already exceeded",
    "secondary rate limit",
];

const NOT_FOUND: [&str; 4] = [
    "http 404",
    "404 not found",
    "404 group not found",
    "404 project not found",
];

const NOT_AUTHENTICATED: [&str; 12] = [
    "http 401",
    "http 403",
    "401 unauthorized",
    "bad credentials",
    "auth login",
    "not logged in",
    "no token",
    "authentication required",
    "authentication failed",
    "requires authentication",
    // The login was revoked, or is too old to be renewed.
    "invalid_grant",
    "invalid_token",
];

/// `glab` renews its login before it sends the request. When that fails, the host was never asked,
/// so even a 404 says nothing about a repo.
const LOGIN_RENEWAL: [&str; 2] = ["cannot fetch token", "/oauth/token"];

/// In lower case. `glab` breaks long lines anywhere between two words.
fn on_one_line(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    words.join(" ").to_ascii_lowercase()
}

/// Classify a failed `gh api` / `glab api` call from its output.
fn classify_failure(
    cli: &str,
    host: &str,
    endpoint: &str,
    stderr: &str,
    stdout: &str,
) -> RemoteError {
    let detail = match stderr.trim() {
        "" => stdout.trim(),
        stderr => stderr,
    };
    // Before "not found": a host that was not asked has not confirmed anything.
    let reason = on_one_line(detail);
    let has = |phrases: &[&str]| phrases.iter().any(|phrase| reason.contains(phrase));
    if has(&UNREACHABLE) {
        return RemoteError::Unreachable {
            host: host.to_string(),
            detail: safe_text(detail),
        };
    }
    if has(&RATE_LIMITED) {
        return RemoteError::RateLimited {
            host: host.to_string(),
            detail: safe_text(detail),
        };
    }
    let is_about_login = has(&LOGIN_RENEWAL);
    let text = on_one_line(&format!("{stderr}\n{stdout}"));
    let has = |phrases: &[&str]| phrases.iter().any(|phrase| text.contains(phrase));
    if !is_about_login && has(&NOT_FOUND) {
        return RemoteError::NotFound(endpoint.to_string());
    }
    if has(&NOT_AUTHENTICATED) {
        return RemoteError::NotAuthenticated {
            cli: cli.to_string(),
            host: host.to_string(),
        };
    }
    RemoteError::Failed(format!("{cli} api {endpoint}: {}", safe_text(detail)))
}

/// Percent-encode a path for use as a single URL segment (`a/b` → `a%2Fb`).
fn url_encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(char::from(byte));
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Flatten `--paginate` output: one array, or several arrays concatenated back to back.
fn parse_json_items(stdout: &str) -> Result<Vec<Value>, RemoteError> {
    let mut items = Vec::new();
    for value in serde_json::Deserializer::from_str(stdout).into_iter::<Value>() {
        match value
            .map_err(|e| RemoteError::Failed(safe_text(&format!("invalid JSON from CLI: {e}"))))?
        {
            Value::Array(page) => items.extend(page),
            other => items.push(other),
        }
    }
    Ok(items)
}

fn str_field(item: &Value, key: &str) -> Option<String> {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_github_repos(stdout: &str) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
    let mut repos = Vec::new();
    for item in parse_json_items(stdout)? {
        let Some(full_path) = str_field(&item, "full_name") else {
            return Err(RemoteError::Failed(
                "unexpected GitHub payload: repo without full_name".into(),
            ));
        };
        let name = str_field(&item, "name").unwrap_or_else(|| last_segment(&full_path));
        repos.push(RemoteRepoInfo {
            full_path,
            name,
            web_url: str_field(&item, "html_url"),
            ssh_url: str_field(&item, "ssh_url"),
            https_url: str_field(&item, "clone_url"),
            default_branch: str_field(&item, "default_branch"),
            archived: item
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            description: str_field(&item, "description"),
        });
    }
    Ok(repos)
}

fn parse_gitlab_projects(stdout: &str) -> Result<Vec<RemoteRepoInfo>, RemoteError> {
    let mut repos = Vec::new();
    for item in parse_json_items(stdout)? {
        let Some(full_path) = str_field(&item, "path_with_namespace") else {
            return Err(RemoteError::Failed(
                "unexpected GitLab payload: project without path_with_namespace".into(),
            ));
        };
        let name = str_field(&item, "path").unwrap_or_else(|| last_segment(&full_path));
        repos.push(RemoteRepoInfo {
            full_path,
            name,
            web_url: str_field(&item, "web_url"),
            ssh_url: str_field(&item, "ssh_url_to_repo"),
            https_url: str_field(&item, "http_url_to_repo"),
            default_branch: str_field(&item, "default_branch"),
            archived: item
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            description: str_field(&item, "description"),
        });
    }
    Ok(repos)
}

fn last_segment(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::config::ClonePolicy;
    use std::sync::Mutex;

    struct FakeRunner {
        calls: Mutex<Vec<Vec<String>>>,
        responses: Mutex<Vec<std::io::Result<CommandOutput>>>,
    }

    impl FakeRunner {
        fn new(responses: Vec<std::io::Result<CommandOutput>>) -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                responses: Mutex::new(responses),
            }
        }
    }

    impl CommandRunner for &FakeRunner {
        fn run(
            &self,
            program: &str,
            args: &[String],
            _: Wanted<'_>,
        ) -> std::io::Result<CommandOutput> {
            let mut call = vec![program.to_string()];
            call.extend(args.iter().cloned());
            if let Ok(mut calls) = self.calls.lock() {
                calls.push(call);
            }
            match self.responses.lock() {
                Ok(mut r) if !r.is_empty() => r.remove(0),
                _ => Err(std::io::Error::other("no canned response")),
            }
        }
    }

    fn ok(stdout: &str) -> std::io::Result<CommandOutput> {
        Ok(CommandOutput {
            success: true,
            stdout: stdout.into(),
            stderr: String::new(),
        })
    }

    fn fail(stderr: &str) -> std::io::Result<CommandOutput> {
        Ok(CommandOutput {
            success: false,
            stdout: String::new(),
            stderr: stderr.into(),
        })
    }

    fn source(provider: RemoteProvider, path: &str) -> RemoteSource {
        RemoteSource {
            name: "acme".into(),
            provider,
            host: Some("git.example.com".into()),
            path: path.into(),
            clone_root: "/tmp/acme".into(),
            clone_policy: ClonePolicy::Manual,
            include_archived: true,
            protocol: None,
        }
    }

    #[test]
    fn url_encode_path_encodes_slashes() {
        assert_eq!(
            url_encode_path("acme/platform/api"),
            "acme%2Fplatform%2Fapi"
        );
        assert_eq!(url_encode_path("a b"), "a%20b");
    }

    #[test]
    fn parse_json_items_handles_concatenated_pages() {
        let items = parse_json_items("[{\"a\":1},{\"a\":2}][{\"a\":3}]\n").expect("parse");
        assert_eq!(items.len(), 3);
        assert!(parse_json_items("[]").expect("empty").is_empty());
        assert!(parse_json_items("").expect("blank").is_empty());
        assert!(parse_json_items("[{").is_err());
    }

    #[test]
    fn parse_gitlab_projects_maps_fields() {
        let json = r#"[{"path_with_namespace":"acme/platform/api","path":"api",
            "web_url":"https://git.example.com/acme/platform/api",
            "ssh_url_to_repo":"git@git.example.com:acme/platform/api.git",
            "http_url_to_repo":"https://git.example.com/acme/platform/api.git",
            "default_branch":"main","archived":true,"description":""}]"#;
        let repos = parse_gitlab_projects(json).expect("parse");
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].full_path, "acme/platform/api");
        assert_eq!(repos[0].name, "api");
        assert!(repos[0].archived);
        assert_eq!(repos[0].description, None);
        assert_eq!(
            repos[0].ssh_url.as_deref(),
            Some("git@git.example.com:acme/platform/api.git")
        );
    }

    #[test]
    fn parse_github_repos_maps_fields_and_rejects_bad_payload() {
        let json = r#"[{"full_name":"acme/web","name":"web","html_url":"https://github.com/acme/web",
            "ssh_url":"git@github.com:acme/web.git","clone_url":"https://github.com/acme/web.git",
            "default_branch":"main","archived":false}]"#;
        let repos = parse_github_repos(json).expect("parse");
        assert_eq!(
            repos[0].https_url.as_deref(),
            Some("https://github.com/acme/web.git")
        );
        assert!(parse_github_repos(r#"[{"name":"x"}]"#).is_err());
    }

    #[test]
    fn classify_failure_distinguishes_not_found_auth_and_other() {
        assert!(matches!(
            classify_failure(
                "gh",
                "github.com",
                "orgs/x/repos",
                "gh: Not Found (HTTP 404)",
                ""
            ),
            RemoteError::NotFound(_)
        ));
        assert!(matches!(
            classify_failure("glab", "h", "e", "glab: 404 Group Not Found (HTTP 404)", ""),
            RemoteError::NotFound(_)
        ));
        assert!(matches!(
            classify_failure(
                "gh",
                "github.com",
                "e",
                "To get started, run: gh auth login",
                ""
            ),
            RemoteError::NotAuthenticated { .. }
        ));
        assert!(matches!(
            classify_failure("glab", "h", "e", "glab: 401 Unauthorized (HTTP 401)", ""),
            RemoteError::NotAuthenticated { .. }
        ));
        assert!(matches!(
            classify_failure("gh", "h", "e", "connection reset", ""),
            RemoteError::Failed(_)
        ));
    }

    #[test]
    fn gitlab_listing_encodes_group_and_includes_subgroups() {
        let runner = FakeRunner::new(vec![ok("[]")]);
        let provider = GhGlabProvider::with_runner(&runner);
        let repos = provider
            .list_repos(&source(RemoteProvider::Gitlab, "/acme/platform/"), &|| true)
            .expect("list");
        assert!(repos.is_empty());
        let calls = runner.calls.lock().expect("calls");
        let call = calls[0].join(" ");
        assert!(
            call.starts_with(
                "glab api --hostname git.example.com --paginate groups/acme%2Fplatform/projects?"
            ),
            "{call}"
        );
        assert!(call.contains("include_subgroups=true"));
    }

    #[test]
    fn github_listing_falls_back_to_user_endpoint_on_404() {
        let runner = FakeRunner::new(vec![
            fail("gh: Not Found (HTTP 404)"),
            ok(r#"[{"full_name":"me/tool","name":"tool"}]"#),
        ]);
        let provider = GhGlabProvider::with_runner(&runner);
        let repos = provider
            .list_repos(&source(RemoteProvider::Github, "me"), &|| true)
            .expect("list");
        assert_eq!(repos[0].full_path, "me/tool");
        let calls = runner.calls.lock().expect("calls");
        assert!(calls[0].join(" ").contains("orgs/me/repos"));
        assert!(calls[1].join(" ").contains("users/me/repos"));
    }

    #[test]
    fn missing_cli_is_reported() {
        let runner = FakeRunner::new(vec![Err(std::io::Error::from(
            std::io::ErrorKind::NotFound,
        ))]);
        let provider = GhGlabProvider::with_runner(&runner);
        let err = provider
            .list_repos(&source(RemoteProvider::Gitlab, "acme"), &|| true)
            .expect_err("missing");
        assert_eq!(err, RemoteError::CliMissing { cli: "glab".into() });
    }

    #[test]
    fn repo_exists_maps_404_to_false_and_other_errors_through() {
        let runner = FakeRunner::new(vec![
            fail("glab: 404 Project Not Found (HTTP 404)"),
            ok(r#"{"username":"me"}"#),
            fail("glab: 500 boom"),
            ok("{}"),
        ]);
        let provider = GhGlabProvider::with_runner(&runner);
        let src = source(RemoteProvider::Gitlab, "acme");
        assert_eq!(provider.repo_exists(&src, "acme/gone", &|| true), Ok(false));
        assert!(matches!(
            provider.repo_exists(&src, "acme/x", &|| true),
            Err(RemoteError::Failed(_))
        ));
        assert_eq!(provider.repo_exists(&src, "acme/here", &|| true), Ok(true));
    }

    fn endpoint_of(runner: &FakeRunner, call: usize) -> String {
        let calls = runner.calls.lock().expect("calls");
        calls[call].join(" ")
    }

    #[test]
    fn repo_exists_queries_the_provider_specific_endpoint() {
        let runner = FakeRunner::new(vec![ok("{}"), ok("{}")]);
        let provider = GhGlabProvider::with_runner(&runner);
        assert_eq!(
            provider.repo_exists(&source(RemoteProvider::Github, "acme"), "acme/web", &|| {
                true
            }),
            Ok(true)
        );
        assert_eq!(
            provider.repo_exists(
                &source(RemoteProvider::Gitlab, "acme"),
                "acme/platform/api",
                &|| true
            ),
            Ok(true)
        );
        assert_eq!(
            endpoint_of(&runner, 0),
            "gh api --hostname git.example.com repos/acme/web"
        );
        // GitLab needs the whole path as one encoded segment, or the host answers 404 and the
        // repo would look "confirmed gone".
        assert_eq!(
            endpoint_of(&runner, 1),
            "glab api --hostname git.example.com projects/acme%2Fplatform%2Fapi"
        );
    }

    #[test]
    fn repo_exists_believes_a_404_only_with_a_login() {
        for (user, is_expected) in [
            (
                fail("glab: 401 Unauthorized (HTTP 401)"),
                (|e| matches!(e, RemoteError::NotAuthenticated { .. })) as fn(&RemoteError) -> bool,
            ),
            (fail("glab: 502 Bad Gateway (HTTP 502)"), |e| {
                matches!(e, RemoteError::Failed(_))
            }),
            (fail("glab: 404 Not Found (HTTP 404)"), |e| {
                matches!(e, RemoteError::NotFound(_))
            }),
        ] {
            let not_found = fail("glab: 404 Project Not Found (HTTP 404)");
            let runner = FakeRunner::new(vec![not_found, user]);
            let provider = GhGlabProvider::with_runner(&runner);
            let source = source(RemoteProvider::Gitlab, "acme");

            let answer = provider.repo_exists(&source, "acme/x", &|| true);

            let error = answer.expect_err("nobody is logged in");
            assert!(is_expected(&error), "{error:?}");
            assert_eq!(
                endpoint_of(&runner, 1),
                "glab api --hostname git.example.com user"
            );
        }
    }

    #[test]
    fn repo_exists_does_not_treat_auth_failures_as_gone() {
        let runner = FakeRunner::new(vec![
            fail("gh: Resource not accessible (HTTP 403)"),
            fail("glab: 401 Unauthorized"),
        ]);
        let provider = GhGlabProvider::with_runner(&runner);
        for provider_kind in [RemoteProvider::Github, RemoteProvider::Gitlab] {
            let result = provider.repo_exists(&source(provider_kind, "acme"), "acme/x", &|| true);
            assert!(
                matches!(result, Err(RemoteError::NotAuthenticated { .. })),
                "{provider_kind:?}: {result:?}"
            );
        }
    }

    #[test]
    fn classify_failure_covers_auth_variants_and_stdout_borne_errors() {
        for text in [
            "gh: HTTP 403: Forbidden",
            "You are not logged in to any hosts",
            "no token found for host",
            "authentication required",
        ] {
            assert!(
                matches!(
                    classify_failure("gh", "h", "e", text, ""),
                    RemoteError::NotAuthenticated { .. }
                ),
                "{text}"
            );
        }
        // The CLI sometimes prints the API error on stdout and leaves stderr empty.
        assert!(matches!(
            classify_failure("gh", "h", "e", "", "{\"message\":\"Not Found\"} (HTTP 404)"),
            RemoteError::NotFound(_)
        ));
        match classify_failure("gh", "h", "ep", "", "gateway exploded") {
            RemoteError::Failed(msg) => assert!(msg.contains("gateway exploded"), "{msg}"),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    /// Word for word what `glab` prints without the VPN, and right after it came up.
    const NO_CONNECTION: &str = "Post \"https://git.example.com/oauth/token\": \
         dial tcp: lookup git.example.com: no such host";
    const TOO_MANY_REQUESTS: &str =
        "oauth2: cannot fetch token: 429 Too Many Requests\nResponse: Retry later";

    #[test]
    fn failures_that_pass_by_themselves_are_no_missing_login() {
        let host = || "git.example.com".to_string();
        assert_eq!(
            classify_failure("glab", &host(), "user", NO_CONNECTION, ""),
            RemoteError::Unreachable {
                host: host(),
                detail: NO_CONNECTION.into()
            }
        );
        assert_eq!(
            classify_failure("glab", &host(), "user", TOO_MANY_REQUESTS, ""),
            RemoteError::RateLimited {
                host: host(),
                detail: TOO_MANY_REQUESTS.into()
            }
        );
        for text in [
            "gh: API rate limit exceeded for user ID 1. (HTTP 403)",
            "gh: You have exceeded a secondary rate limit. (HTTP 403)",
        ] {
            let error = classify_failure("gh", "h", "e", text, "");
            assert!(matches!(error, RemoteError::RateLimited { .. }), "{text}");
        }
        for text in [
            "error connecting to git.example.com\ncheck your internet connection",
            "net/http: TLS handshake timeout",
            "read tcp: read: connection reset by\n  peer.",
            "Post \"https://h/oauth/token\": Proxy Authentication Required",
            "oauth2: cannot fetch token: 511 Network Authentication Required",
        ] {
            let error = classify_failure("gh", "h", "e", text, "");
            assert!(matches!(error, RemoteError::Unreachable { .. }), "{text}");
        }
    }

    #[test]
    fn login_that_cannot_be_renewed_is_a_missing_login() {
        let text = "oauth2: \"invalid_grant\" \"The provided authorization grant is invalid\"";
        let error = classify_failure("glab", "h", "e", text, "");
        assert!(matches!(error, RemoteError::NotAuthenticated { .. }));
    }

    #[test]
    fn host_that_was_not_reached_has_not_confirmed_that_a_repo_is_gone() {
        let src = source(RemoteProvider::Gitlab, "acme");
        for trouble in [NO_CONNECTION, TOO_MANY_REQUESTS] {
            let unclear = format!("{trouble}\n404 Not Found");
            let not_found = "glab: 404 Project Not Found (HTTP 404)";
            for answers in [vec![fail(&unclear)], vec![fail(not_found), fail(trouble)]] {
                let runner = FakeRunner::new(answers);
                let provider = GhGlabProvider::with_runner(&runner);
                let answer = provider.repo_exists(&src, "acme/x", &|| true);
                assert!(answer.is_err(), "{trouble}: {answer:?}");
            }
        }
    }

    #[test]
    fn a_404_while_the_login_is_renewed_does_not_mean_that_a_repo_is_gone() {
        for renewal in [
            "oauth2: cannot fetch token: 404 Not Found\nResponse: no such page",
            "oauth2: cannot fetch\n  token: 404 Not Found",
            "Post \"https://git.example.com/oauth/token\": 404 Not Found",
        ] {
            let runner = FakeRunner::new(vec![fail(renewal), ok(r#"{"username":"me"}"#)]);
            let provider = GhGlabProvider::with_runner(&runner);
            let src = source(RemoteProvider::Gitlab, "acme");
            let answer = provider.repo_exists(&src, "acme/x", &|| true);
            assert!(matches!(answer, Err(RemoteError::Failed(_))), "{answer:?}");
        }
    }

    #[test]
    fn call_that_took_too_long_means_no_connection() {
        let runner = FakeRunner::new(vec![Err(ErrorKind::TimedOut.into())]);
        let provider = GhGlabProvider::with_runner(&runner);
        let answer = provider.list_repos(&source(RemoteProvider::Gitlab, "acme"), &|| true);
        assert!(matches!(answer, Err(RemoteError::Unreachable { .. })));
    }

    #[test]
    fn error_texts_hold_no_credentials() {
        let secrets = "https://me:s3cret@git.example.com/a glpat-s3cret";
        for text in [
            format!("boom {secrets}"),
            format!("dial tcp: {secrets}"),
            format!("rate limit exceeded {secrets}"),
        ] {
            for (stderr, stdout) in [(text.as_str(), ""), ("", text.as_str())] {
                let error = classify_failure("glab", "h", "e", stderr, stdout);
                let shown = format!("{error} {error:?}");
                assert!(!shown.contains("s3cret"), "{shown}");
                assert!(shown.contains("git.example.com"), "{shown}");
            }
        }
    }

    #[test]
    fn classify_failure_prefers_not_found_over_auth_wording() {
        // A 404 body that also mentions authentication must stay "not found": that is what
        // lets the org -> user fallback and prune's 404 confirmation work.
        assert!(matches!(
            classify_failure(
                "gh",
                "h",
                "e",
                "gh: Not Found (HTTP 404); authentication succeeded",
                ""
            ),
            RemoteError::NotFound(_)
        ));
    }

    #[test]
    fn github_listing_does_not_fall_back_on_non_404_errors() {
        let runner = FakeRunner::new(vec![
            fail("gh: Server Error (HTTP 500)"),
            ok(r#"[{"full_name":"me/tool"}]"#),
        ]);
        let provider = GhGlabProvider::with_runner(&runner);
        let err = provider
            .list_repos(&source(RemoteProvider::Github, "me"), &|| true)
            .expect_err("500 is not a missing org");
        assert!(matches!(err, RemoteError::Failed(_)), "{err:?}");
        assert_eq!(runner.calls.lock().expect("calls").len(), 1, "no user call");
    }

    #[test]
    fn github_listing_reports_not_found_when_org_and_user_both_404() {
        let runner = FakeRunner::new(vec![
            fail("gh: Not Found (HTTP 404)"),
            fail("gh: Not Found (HTTP 404)"),
        ]);
        let provider = GhGlabProvider::with_runner(&runner);
        let err = provider
            .list_repos(&source(RemoteProvider::Github, "ghost"), &|| true)
            .expect_err("nobody home");
        match err {
            RemoteError::NotFound(endpoint) => assert!(endpoint.contains("users/ghost/repos")),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn list_repos_rejects_malformed_payloads_instead_of_returning_a_partial_listing() {
        let src = source(RemoteProvider::Gitlab, "acme");
        let runner = FakeRunner::new(vec![ok(r#"[{"path":"orphan"}]"#), ok("[{")]);
        let provider = GhGlabProvider::with_runner(&runner);
        let err = provider
            .list_repos(&src, &|| true)
            .expect_err("no path_with_namespace");
        assert!(
            matches!(&err, RemoteError::Failed(m) if m.contains("path_with_namespace")),
            "{err:?}"
        );
        let err = provider
            .list_repos(&src, &|| true)
            .expect_err("truncated JSON");
        assert!(
            matches!(&err, RemoteError::Failed(m) if m.contains("invalid JSON")),
            "{err:?}"
        );
    }

    #[test]
    fn cli_git_protocol_reads_cli_config() {
        let runner = FakeRunner::new(vec![ok("ssh\n"), fail("unknown key")]);
        let provider = GhGlabProvider::with_runner(&runner);
        let src = source(RemoteProvider::Gitlab, "acme");
        assert_eq!(provider.cli_git_protocol(&src), Some(GitProtocol::Ssh));
        assert_eq!(provider.cli_git_protocol(&src), None);
    }

    #[test]
    fn kind_of_an_error_survives_being_stored() {
        for kind in [
            RemoteErrorKind::CliMissing,
            RemoteErrorKind::NoLogin,
            RemoteErrorKind::Unreachable,
            RemoteErrorKind::RateLimited,
            RemoteErrorKind::Failed,
        ] {
            assert_eq!(RemoteErrorKind::parse(kind.as_str()), kind);
        }
        assert_eq!(
            RemoteErrorKind::parse("from the future"),
            RemoteErrorKind::Failed
        );
    }

    #[test]
    fn cli_is_found_without_the_path_of_a_shell() {
        // No installed program has this name.
        const PROGRAM: &str = "workpot-test-cli";
        let home = tempfile::tempdir().expect("tempdir");
        let install = |folder: &str| {
            let folder = home.path().join(folder);
            std::fs::create_dir_all(&folder).expect("mkdir");
            std::fs::write(folder.join(PROGRAM), "").expect("program");
            folder.join(PROGRAM).display().to_string()
        };
        let find = |variables: &[(&str, &str)]| {
            find_cli(PROGRAM, |name| match name {
                "HOME" => Some(home.path().to_path_buf()),
                _ => variables
                    .iter()
                    .find(|(variable, _)| *variable == name)
                    .map(|(_, folder)| home.path().join(folder)),
            })
        };
        assert_eq!(find(&[]), PROGRAM, "left to the PATH");

        let shim = install(".local/share/mise/shims");
        assert_eq!(find(&[]), shim);
        let moved = install("tools/shims");
        assert_eq!(find(&[("MISE_DATA_DIR", "tools")]), moved);
        let data = install("data/mise/shims");
        assert_eq!(find(&[("XDG_DATA_HOME", "data")]), data);
        let in_path = install("bin");
        assert_eq!(find(&[("PATH", "bin")]), in_path);
        let linked = install(".local/bin");
        assert_eq!(find(&[]), linked);

        // Whether it exists or not.
        let only = home.path().join("only").join(PROGRAM);
        let only = only.display().to_string();
        assert_eq!(find(&[("WORKPOT_CLI_DIR", "only")]), only);
    }
}
