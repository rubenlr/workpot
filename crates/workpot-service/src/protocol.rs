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
mod names;

pub use messages::{
    BranchList, BranchParams, ConvertParams, Empty, EventMergeRequest, ExcludeList, ExcludeParams,
    Hello, HideBranchParams, MergeRequest, MergeRequestCheckout, MergeRequestHost,
    MergeRequestList, NotificationStatus, Nullable, PathParams, Paths, Problem, RemoteNameParams,
    RemoteSourceList, RemoveRootParams, RepoList, RepoParams, ResolvedRepo, RootList, RunningSync,
    SetAliasParams, SetNotesParams, SetPinnedParams, SetRemoteParams, Status, Subscribed,
    SwitchedWorktree, SyncBranchParams, SyncParams, SyncStatus, TagList, TagParams,
    UnclonedRepoList,
};
pub use names::{error_code, event, host_state, method, notification_state, problem_code};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::path::PathBuf;

pub const PROTOCOL_VERSION: u32 = 1;

/// Longest request line, without its newline.
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_request: Option<EventMergeRequest>,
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
            merge_request: None,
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
