//! Wire format: one JSON object per line, in both directions.
//!
//! Request: `{"protocol":1,"id":1,"method":"repos.list","params":{}}`
//! Response: `{"id":1,"result":…}` or `{"id":1,"error":{"code":"…","message":"…"}}`
//!
//! Event: `{"event":"repo.changed","seq":7,"time":1766650000,"path":"/…"}`
//!
//! A connection answers its requests in order; use another connection to run requests side by
//! side. New optional fields do not change [`PROTOCOL_VERSION`]; anything breaking does. Two
//! things stay the same in every version: this envelope, and `service.shutdown`.

mod messages;

pub use messages::{
    BranchList, BranchParams, ConvertParams, Empty, ExcludeList, ExcludeParams, Hello,
    HideBranchParams, Nullable, PathParams, Paths, Problem, RemoteNameParams, RemoteSourceList,
    RemoveRootParams, RepoList, RepoParams, ResolvedRepo, RootList, RunningSync, SetAliasParams,
    SetNotesParams, SetPinnedParams, SetRemoteParams, Status, Subscribed, SwitchedWorktree,
    SyncBranchParams, SyncStatus, TagList, TagParams, UnclonedRepoList,
};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::path::PathBuf;

pub const PROTOCOL_VERSION: u32 = 1;

/// Longest request line, without its newline.
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Constants for names that clients see, and `ALL` of them, to check that the documentation
/// describes each one.
macro_rules! names {
    ($($(#[$doc:meta])* $name:ident = $text:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = $text;)*
        pub const ALL: &[&str] = &[$($name),*];
    };
}

/// Method names, with their parameters and result. Without a note, both are [`Empty`].
///
/// Methods that take paths want them absolute.
pub mod method {
    names! {
        /// Returns [`Hello`](super::Hello).
        HELLO = "service.hello";
        SHUTDOWN = "service.shutdown";
        /// Returns [`Paths`](super::Paths).
        PATHS = "service.paths";
        /// Answers at once, also while a sync runs. Returns [`Status`](super::Status).
        STATUS = "service.status";

        /// Returns [`Config`](workpot_core::domain::Config).
        CONFIG_GET = "config.get";

        /// Returns [`RepoList`](super::RepoList).
        REPOS_LIST = "repos.list";
        /// Indexed remote repos that are not cloned. Returns
        /// [`UnclonedRepoList`](super::UnclonedRepoList).
        REPOS_LIST_UNCLONED = "repos.list_uncloned";
        /// [`PathParams`](super::PathParams); returns [`RepoRecord`](workpot_core::RepoRecord).
        REPOS_ADD = "repos.add";
        /// [`PathParams`](super::PathParams).
        REPOS_REMOVE = "repos.remove";
        /// [`ConvertParams`](super::ConvertParams); returns
        /// [`ConvertResult`](workpot_core::services::repo_convert::ConvertResult).
        REPOS_CONVERT = "repos.convert";
        /// [`RepoParams`](super::RepoParams); returns [`ResolvedRepo`](super::ResolvedRepo).
        REPOS_RESOLVE = "repos.resolve";
        /// Clone an indexed remote repo. [`RepoParams`](super::RepoParams), without `path`; returns
        /// [`CloneOutcome`](workpot_core::services::remote_clone::CloneOutcome).
        REPOS_CLONE = "repos.clone";
        /// Resolve a repo, clone it when its source policy allows that, and say what to open.
        /// [`RepoParams`](super::RepoParams); returns
        /// [`OpenTarget`](workpot_core::services::launch::OpenTarget).
        REPOS_PREPARE_OPEN = "repos.prepare_open";
        /// Record that a repo was opened. [`PathParams`](super::PathParams), with the `path` that
        /// [`REPOS_PREPARE_OPEN`] returned.
        REPOS_MARK_OPENED = "repos.mark_opened";
        /// [`SetPinnedParams`](super::SetPinnedParams).
        REPOS_SET_PINNED = "repos.set_pinned";
        /// [`SetAliasParams`](super::SetAliasParams).
        REPOS_SET_ALIAS = "repos.set_alias";
        /// [`SetNotesParams`](super::SetNotesParams).
        REPOS_SET_NOTES = "repos.set_notes";
        /// Pull a branch where it is checked out. Waits, like [`REPOS_PUSH`], [`BRANCHES_SWITCH`],
        /// [`REPOS_CONVERT`] and the fetch of a sync, until none of them runs on this repo.
        /// [`SyncBranchParams`](super::SyncBranchParams); returns
        /// [`SyncedBranch`](workpot_core::SyncedBranch).
        REPOS_PULL = "repos.pull";
        /// Push a local branch. Takes turns like [`REPOS_PULL`].
        /// [`SyncBranchParams`](super::SyncBranchParams); returns
        /// [`SyncedBranch`](workpot_core::SyncedBranch).
        REPOS_PUSH = "repos.push";

        /// [`RepoParams`](super::RepoParams); returns [`BranchList`](super::BranchList), with the
        /// hidden branches.
        BRANCHES_LIST = "branches.list";
        /// [`HideBranchParams`](super::HideBranchParams).
        BRANCHES_SET_HIDDEN = "branches.set_hidden";
        /// Takes turns like [`REPOS_PULL`]. [`BranchParams`](super::BranchParams); returns
        /// [`SwitchedWorktree`](super::SwitchedWorktree).
        BRANCHES_SWITCH = "branches.switch";

        /// Remote sources, then the local catalog. Returns
        /// [`FullSyncSummary`](workpot_core::services::sync::FullSyncSummary).
        SYNC_FULL = "sync.full";
        /// Returns
        /// [`LocalCatalogSyncSummary`](workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary).
        SYNC_LOCAL = "sync.local";
        /// Returns
        /// [`RemoteSyncSummary`](workpot_core::services::remote_catalog_sync::RemoteSyncSummary).
        SYNC_REMOTE = "sync.remote";

        /// Returns [`RemoteSourceList`](super::RemoteSourceList).
        REMOTES_LIST = "remotes.list";
        /// [`RemoteSource`](workpot_core::domain::config::RemoteSource).
        REMOTES_ADD = "remotes.add";
        /// [`SetRemoteParams`](super::SetRemoteParams).
        REMOTES_SET = "remotes.set";
        /// [`RemoteNameParams`](super::RemoteNameParams).
        REMOTES_REMOVE = "remotes.remove";

        /// Returns [`ExcludeList`](super::ExcludeList).
        EXCLUDES_LIST = "excludes.list";
        /// [`ExcludeParams`](super::ExcludeParams).
        EXCLUDES_REMOVE = "excludes.remove";

        /// Returns [`RootList`](super::RootList).
        ROOTS_LIST = "roots.list";
        /// Add a watch root and scan it. [`PathParams`](super::PathParams). Returns
        /// [`LocalCatalogSyncSummary`](workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary).
        ROOTS_ADD = "roots.add";
        /// [`RemoveRootParams`](super::RemoveRootParams).
        ROOTS_REMOVE = "roots.remove";

        /// [`RepoParams`](super::RepoParams); returns [`TagList`](super::TagList).
        TAGS_LIST = "tags.list";
        /// [`TagParams`](super::TagParams).
        TAGS_ADD = "tags.add";
        /// [`TagParams`](super::TagParams).
        TAGS_REMOVE = "tags.remove";

        /// Turn the connection into a stream of [`Event`](super::Event)s. The service answers no
        /// further request on it. Returns [`Subscribed`](super::Subscribed).
        EVENTS_SUBSCRIBE = "events.subscribe";

        /// Delete the catalog and start with an empty one. The configuration stays. Waits for running
        /// requests, such as a clone; others go on until then. Returns
        /// [`DatabaseReset`](workpot_core::infra::store::DatabaseReset).
        DB_RESET = "db.reset";
    }
}

/// Stable values of [`ErrorBody::code`]. Strings, so that a client can meet a newer one.
pub mod error_code {
    names! {
        /// Not one JSON object with `protocol`, `id` and `method`. The service then disconnects.
        MALFORMED_REQUEST = "malformed_request";
        /// Longer than [`super::MAX_REQUEST_BYTES`]. The service then disconnects.
        REQUEST_TOO_LARGE = "request_too_large";
        /// The body also carries `service_version` and `protocol`.
        UNSUPPORTED_PROTOCOL = "unsupported_protocol";
        UNKNOWN_METHOD = "unknown_method";
        /// The parameters do not fit the method.
        INVALID_PARAMS = "invalid_params";
        /// The service then disconnects; try again later.
        TOO_MANY_CONNECTIONS = "too_many_connections";
        /// The connection can still be used for other requests.
        TOO_MANY_SUBSCRIBERS = "too_many_subscribers";
        /// The service is stopping and does not start this request any more.
        STOPPING = "stopping";
        /// The client disconnected before its request could begin.
        CANCELLED = "cancelled";
        /// Nothing that the caller can change, for example a database error.
        INTERNAL = "internal";

        /// No such repo, exclude or remote source.
        NOT_FOUND = "not_found";
        /// Also when a repo name is ambiguous; the message then lists the matches.
        INVALID_INPUT = "invalid_input";
        INVALID_PATH = "invalid_path";
        NOT_A_GIT_REPO = "not_a_git_repo";
        ALREADY_REGISTERED = "already_registered";
        WATCH_ROOT_NOT_FOUND = "watch_root_not_found";
        WATCH_ROOT_ALREADY_EXISTS = "watch_root_already_exists";
        LIMITS_EXCEEDED = "limits_exceeded";
        PIN_CAP_EXCEEDED = "pin_cap_exceeded";
        SYNC_CAP_EXCEEDED = "sync_cap_exceeded";
        CONVERSION_PREFLIGHT = "conversion_preflight";
        CONVERSION_FAILED = "conversion_failed";
        CLONE_FAILED = "clone_failed";
        /// Switching the branch could lose work, or is not possible now.
        SWITCH_REFUSED = "switch_refused";
        /// A pull or push ran and failed. The detail is what it printed.
        GIT_FAILED = "git_failed";
        /// The repo was found but cannot be opened: not cloned, or cloning it failed.
        OPEN_FAILED = "open_failed";
        /// The change would make the configuration invalid.
        INVALID_CONFIG = "invalid_config";
    }
}

/// Stable values of [`Event::event`]. Strings, so that a client can meet a newer one, which it
/// ignores.
///
/// An event says what to read again. It is sent after the change can be read.
pub mod event {
    names! {
        /// A repo came into the catalog. Stands for everything about it.
        REPO_ADDED = "repo.added";
        /// A repo left the catalog. Stands for everything about it.
        REPO_REMOVED = "repo.removed";
        /// A field of the repo in the answer to `repos.list` changed, except `git_refreshed_at`.
        REPO_CHANGED = "repo.changed";
        /// Branches of the repo came, went, moved to another commit, or were hidden or shown.
        BRANCH_CHANGED = "branch.changed";
        /// Worktrees of the repo came or went, or have another branch checked out.
        WORKTREE_CHANGED = "worktree.changed";
        /// Anything in the catalog may have changed, for example because of `db.reset`.
        CATALOG_CHANGED = "catalog.changed";
        /// Carries [`Event::scope`](super::Event::scope).
        SYNC_STARTED = "sync.started";
        /// Carries [`Event::scope`](super::Event::scope) and [`Event::ok`](super::Event::ok).
        SYNC_FINISHED = "sync.finished";
        /// The client did not keep up. All events up to and including this number may be missing.
        LOST = "events.lost";
        /// Nothing happened for a while. Repeats the number of the event before.
        HEARTBEAT = "events.heartbeat";
    }
}

/// Stable values of [`Problem::code`]. Strings, so that a client can meet a newer one.
pub mod problem_code {
    names! {
        /// The last local sync failed.
        LOCAL_SYNC_FAILED = "local_sync_failed";
        /// The last sync of a remote source failed. One problem for each source.
        REMOTE_SYNC_FAILED = "remote_sync_failed";
        /// The service has another version than the command.
        SERVICE_VERSION_DIFFERS = "service_version_differs";
        /// The service is too old to tell its status.
        SERVICE_OUTDATED = "service_outdated";
        /// The service speaks another protocol than the command.
        SERVICE_INCOMPATIBLE = "service_incompatible";
        /// A service holds the catalog but does not listen on the socket: it is starting or
        /// stopping, or it listens on another one.
        SERVICE_NOT_LISTENING = "service_not_listening";
        /// Something listens on the socket and gives no proper answer in time.
        SERVICE_UNRESPONSIVE = "service_unresponsive";
        /// The command may not or cannot connect to the socket.
        SERVICE_UNREACHABLE = "service_unreachable";
        /// The service answers but could not tell its status, for example because it cannot read
        /// the catalog.
        STATUS_FAILED = "status_failed";
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Request<'a, P> {
    pub protocol: u32,
    pub id: u64,
    pub method: &'a str,
    pub params: P,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    /// `None` when the request was too broken to read its id.
    pub id: Option<u64>,
    #[serde(flatten)]
    pub outcome: Outcome,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Result(Value),
    Error(ErrorBody),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    /// The part of the message that names the problem, for a client with its own wording.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_version: Option<String>,
    /// The protocol version that the service speaks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u32>,
}

impl ErrorBody {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            detail: None,
            service_version: None,
            protocol: None,
        }
    }

    pub(crate) fn stopping() -> Self {
        Self::new(error_code::STOPPING, "the service is stopping")
    }

    pub(crate) fn cancelled() -> Self {
        Self::new(error_code::CANCELLED, "the client disconnected")
    }

    fn unsupported_protocol(requested: u64) -> Self {
        let version = crate::version();
        Self {
            service_version: Some(version.to_string()),
            protocol: Some(PROTOCOL_VERSION),
            ..Self::new(
                error_code::UNSUPPORTED_PROTOCOL,
                format!(
                    "workpot service {version} speaks protocol {PROTOCOL_VERSION}, not {requested}; \
                     restart the service so that it runs the installed version"
                ),
            )
        }
    }
}

/// A line of the stream that [`method::EVENTS_SUBSCRIBE`] starts. Fields that do not belong to the
/// event are left out.
///
/// Carries no texts, because those of `git` and of a host can contain credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    /// See [`event`].
    pub event: String,
    /// Counts up by one with every event of this service process.
    pub seq: u64,
    /// Unix seconds.
    pub time: i64,
    /// The repo, by its path in the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
    /// `full`, `local` or `remote`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Whether the sync ended without an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

impl Event {
    /// The service sets the number and the time when it sends the event.
    pub(crate) fn new(event: &str) -> Self {
        Self {
            event: event.to_string(),
            seq: 0,
            time: 0,
            path: None,
            scope: None,
            ok: None,
        }
    }
}

/// A request that is answered without being run.
#[derive(Debug, PartialEq)]
pub(crate) struct Refusal {
    pub id: Option<u64>,
    pub error: ErrorBody,
}

/// A request as the service reads it. Borrows the line: a parsed [`Value`] can take a hundred
/// times the memory of its text.
#[derive(Debug)]
pub(crate) struct IncomingRequest<'a> {
    pub id: u64,
    pub method: String,
    params: Option<&'a RawValue>,
}

impl IncomingRequest<'_> {
    pub(crate) fn params<T: DeserializeOwned>(&self) -> Result<T, ErrorBody> {
        let params = self.params.map_or("{}", RawValue::get);
        parse_object(params.as_bytes()).map_err(|detail| {
            ErrorBody::new(
                error_code::INVALID_PARAMS,
                format!("invalid parameters for {}: {detail}", self.method),
            )
        })
    }
}

/// The fields of a request, each one unread because its type depends on the protocol.
#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(borrow)]
    protocol: Option<&'a RawValue>,
    #[serde(borrow)]
    id: Option<&'a RawValue>,
    #[serde(borrow)]
    method: Option<&'a RawValue>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
}

/// Serde also reads a struct from an array, which the protocol does not allow.
fn parse_object<'a, T: Deserialize<'a>>(json: &'a [u8]) -> Result<T, String> {
    if json.trim_ascii_start().first() != Some(&b'{') {
        return Err("not a JSON object".to_string());
    }
    serde_json::from_slice(json).map_err(|e| e.to_string())
}

fn parse_field<T: DeserializeOwned>(field: Option<&RawValue>) -> Option<T> {
    serde_json::from_str(field?.get()).ok()
}

/// Check the protocol before the rest, because another version may shape the rest differently.
pub(crate) fn parse_request(line: &[u8]) -> Result<IncomingRequest<'_>, Refusal> {
    let malformed = |id, detail: String| Refusal {
        id,
        error: ErrorBody::new(error_code::MALFORMED_REQUEST, detail),
    };
    let envelope: Envelope = parse_object(line).map_err(|detail| malformed(None, detail))?;
    let id = parse_field(envelope.id);
    let Some(protocol) = parse_field(envelope.protocol) else {
        return Err(malformed(id, "missing protocol number".to_string()));
    };
    if protocol != u64::from(PROTOCOL_VERSION) {
        return Err(Refusal {
            id,
            error: ErrorBody::unsupported_protocol(protocol),
        });
    }
    let Some(request_id) = id else {
        return Err(malformed(None, "missing request id".to_string()));
    };
    let Some(method) = parse_field(envelope.method) else {
        return Err(malformed(id, "missing method name".to_string()));
    };
    Ok(IncomingRequest {
        id: request_id,
        method,
        params: envelope.params,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn refusal(line: &str) -> Refusal {
        parse_request(line.as_bytes()).expect_err("refused")
    }

    #[test]
    fn request_without_params_is_accepted() {
        let request = parse_request(br#"{"protocol":1,"id":7,"method":"service.hello"}"#)
            .expect("valid request");
        assert_eq!(request.id, 7);
        assert_eq!(request.params::<Empty>(), Ok(Empty {}));
    }

    #[test]
    fn params_that_do_not_fit_name_the_method_and_the_problem() {
        for (params, problem) in [
            ("null", "missing field `repo`"),
            ("{}", "missing field `repo`"),
            (r#"{"repo":7}"#, "invalid type"),
            (r#"["sample"]"#, "not a JSON object"),
        ] {
            let line = format!(r#"{{"protocol":1,"id":7,"method":"tags.list","params":{params}}}"#);
            let request = parse_request(line.as_bytes()).expect("valid request");

            let error = request.params::<RepoParams>().expect_err(params);

            assert_eq!(error.code, error_code::INVALID_PARAMS);
            assert!(error.message.contains("tags.list"), "{}", error.message);
            assert!(error.message.contains(problem), "{}", error.message);
        }
    }

    #[test]
    fn relative_paths_are_refused() {
        let parse = |json| parse_object::<PathParams>(json).map(|params| params.path);
        assert_eq!(parse(br#"{"path":"/a/b"}"#), Ok("/a/b".into()));
        let error = parse(br#"{"path":"a/b"}"#).expect_err("relative");
        assert!(error.contains("must be absolute: a/b"), "{error}");
    }

    #[test]
    fn unknown_request_fields_are_ignored() {
        let line = br#"{"protocol":1,"id":7,"method":"service.hello","params":{},"trace":"x"}"#;
        assert!(parse_request(line).is_ok());
    }

    #[test]
    fn broken_requests_are_malformed() {
        for line in [
            "",
            "{",
            "[]",
            r#"[1,1,"service.hello",{}]"#,
            "7",
            r#"{"protocol":1,"id":1,"method":"service.hello"} {}"#,
            r#"{"protocol":1,"id":-1,"method":"service.hello"}"#,
            r#"{"id":1,"method":"service.hello"}"#,
            r#"{"protocol":"1","id":1,"method":"service.hello"}"#,
            r#"{"protocol":1,"method":"service.hello"}"#,
            r#"{"protocol":1,"id":1}"#,
        ] {
            assert_eq!(
                refusal(line).error.code,
                error_code::MALFORMED_REQUEST,
                "{line}"
            );
        }
        let not_utf8 = parse_request(b"{\"protocol\":1,\"id\":1,\"method\":\"\xff\"}");
        assert!(not_utf8.is_err());
    }

    #[test]
    fn another_protocol_is_refused_even_when_its_shape_differs() {
        let refused = refusal(r#"{"protocol":2,"id":9,"call":{"name":"service.hello"}}"#);
        assert_eq!(refused.id, Some(9));
        assert_eq!(refused.error.code, error_code::UNSUPPORTED_PROTOCOL);
        assert_eq!(refused.error.protocol, Some(PROTOCOL_VERSION));
        assert_eq!(
            refused.error.service_version.as_deref(),
            Some(crate::version())
        );

        let beyond_u32 = refusal(r#"{"protocol":4294967297,"id":9,"method":"service.hello"}"#);
        assert_eq!(beyond_u32.error.code, error_code::UNSUPPORTED_PROTOCOL);
    }

    #[test]
    fn responses_have_the_documented_shape() {
        let ok = Response {
            id: Some(1),
            outcome: Outcome::Result(json!({"a": 1})),
        };
        assert_eq!(
            serde_json::to_value(&ok).expect("json"),
            json!({"id": 1, "result": {"a": 1}})
        );

        let failed = Response {
            id: None,
            outcome: Outcome::Error(ErrorBody::new("some_code", "why")),
        };
        assert_eq!(
            serde_json::to_value(&failed).expect("json"),
            json!({"id": null, "error": {"code": "some_code", "message": "why"}})
        );
    }

    #[test]
    fn response_with_an_unknown_field_is_still_read() {
        let response: Response =
            serde_json::from_str(r#"{"id":1,"took_ms":3,"result":{"a":1}}"#).expect("response");
        assert_eq!(response.outcome, Outcome::Result(json!({"a": 1})));
    }
}
