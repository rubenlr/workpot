//! Wire format: one JSON object per line, in both directions.
//!
//! Request: `{"protocol":1,"id":1,"method":"repos.list","params":{}}`
//! Response: `{"id":1,"result":…}` or `{"id":1,"error":{"code":"…","message":"…"}}`
//!
//! A connection answers its requests in order; use another connection to run requests side by
//! side. New optional fields do not change [`PROTOCOL_VERSION`]; anything breaking does. Two
//! things stay the same in every version: this envelope, and `service.shutdown`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use workpot_core::RepoRecord;

pub const PROTOCOL_VERSION: u32 = 1;

/// Longest request line, without its newline.
pub const MAX_REQUEST_BYTES: usize = 1024 * 1024;

/// Method names.
pub mod method {
    pub const HELLO: &str = "service.hello";
    pub const SHUTDOWN: &str = "service.shutdown";
    pub const REPOS_LIST: &str = "repos.list";
}

/// Stable values of [`ErrorBody::code`]. Strings, so that a client can meet a newer one.
pub mod error_code {
    /// Not one JSON object with `protocol`, `id` and `method`. The service then disconnects.
    pub const MALFORMED_REQUEST: &str = "malformed_request";
    /// Longer than [`super::MAX_REQUEST_BYTES`]. The service then disconnects.
    pub const REQUEST_TOO_LARGE: &str = "request_too_large";
    /// The body also carries `service_version` and `protocol`.
    pub const UNSUPPORTED_PROTOCOL: &str = "unsupported_protocol";
    pub const UNKNOWN_METHOD: &str = "unknown_method";
    /// The service then disconnects; try again later.
    pub const TOO_MANY_CONNECTIONS: &str = "too_many_connections";
    pub const INTERNAL: &str = "internal";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub protocol: u32,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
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
            service_version: None,
            protocol: None,
        }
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

/// Result of [`method::HELLO`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub service_version: String,
    pub protocol: u32,
    pub pid: u32,
    /// Unix seconds.
    pub started_at: i64,
}

/// Result of [`method::REPOS_LIST`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoList {
    pub repos: Vec<RepoRecord>,
}

/// A request that is answered without being run.
#[derive(Debug, PartialEq)]
pub(crate) struct Refusal {
    pub id: Option<u64>,
    pub error: ErrorBody,
}

/// Check the protocol before the rest, because another version may shape the rest differently.
pub(crate) fn parse_request(line: &[u8]) -> Result<Request, Refusal> {
    let malformed = |id, detail: String| Refusal {
        id,
        error: ErrorBody::new(error_code::MALFORMED_REQUEST, detail),
    };
    let value: Value =
        serde_json::from_slice(line).map_err(|e| malformed(None, format!("not JSON: {e}")))?;
    let id = value.get("id").and_then(Value::as_u64);
    let Some(protocol) = value.get("protocol").and_then(Value::as_u64) else {
        return Err(malformed(id, "missing protocol number".to_string()));
    };
    if protocol != u64::from(PROTOCOL_VERSION) {
        return Err(Refusal {
            id,
            error: ErrorBody::unsupported_protocol(protocol),
        });
    }
    serde_json::from_value(value).map_err(|e| malformed(id, e.to_string()))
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
        assert_eq!(request.params, Value::Null);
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
            "7",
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
