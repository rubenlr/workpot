//! GraphQL calls through `gh api graphql` and `glab api graphql`.

use super::{CommandOutput, RemoteError, classify_failure, cli_text::safe_text};
use crate::domain::config::RemoteHost;
use serde_json::Value;

/// Far more than a page of merge requests has.
const MAX_ANSWER_BYTES: usize = 8 * 1024 * 1024;

const ENDPOINT: &str = "graphql";

/// Values from outside go to the host in variables only, never into the text of a query.
pub(super) enum Variable<'a> {
    /// Sent as a string, whatever it looks like.
    Text(&'static str, &'a str),
    Number(&'static str, u32),
    Flag(&'static str, bool),
}

/// Arguments for the CLI of `host`.
pub(super) fn arguments(host: &RemoteHost, query: &str, variables: &[Variable<'_>]) -> Vec<String> {
    let mut args: Vec<String> = ["api", ENDPOINT, "--hostname", &host.host]
        .map(String::from)
        .into();
    // `-F` would turn a string that looks like a number into one, and read a file for `@…`.
    args.extend(["-f".into(), format!("query={query}")]);
    for variable in variables {
        let (flag, field) = match variable {
            Variable::Text(name, value) => ("-f", format!("{name}={value}")),
            Variable::Number(name, value) => ("-F", format!("{name}={value}")),
            Variable::Flag(name, value) => ("-F", format!("{name}={value}")),
        };
        args.extend([flag.into(), field]);
    }
    args
}

/// An answer that was understood. With errors, a null in the data can mean "failed".
#[derive(Debug)]
pub(super) struct Answer {
    /// `Null` only when the host does not know some fields.
    pub data: Value,
    /// Messages, safe to show.
    pub errors: Vec<String>,
    /// The `type` of each error. Only GitHub has them.
    pub error_types: Vec<String>,
    /// Where in the data each error is. Empty when the host did not say.
    pub error_paths: Vec<Vec<Value>>,
    /// Names of the fields in the query that this version or edition of the host does not have.
    pub unknown_fields: Vec<String>,
}

impl Answer {
    /// Whether an error can be the reason for a null in the entry at `index` of `list`.
    pub fn has_error_in(&self, list: &str, index: usize) -> bool {
        self.error_paths.iter().any(|path| {
            let has = |name: &str| path.iter().any(|step| step.as_str() == Some(name));
            if has("nodes") && !has(list) {
                return false;
            }
            let mut below = path.iter().skip_while(|step| step.as_str() != Some(list));
            // After the name of the list and `nodes`. Without a number, it can be any entry.
            let entry = below.nth(2).and_then(Value::as_u64);
            entry.is_none_or(|entry| entry == index as u64)
        })
    }

    /// The errors in one text. A host can report one for each entry of a list.
    pub fn reason(&self) -> String {
        const MOST: usize = 3;
        let mut reason = self.errors[..self.errors.len().min(MOST)].join("; ");
        if self.errors.len() > MOST {
            reason.push_str(&format!("; and {} more", self.errors.len() - MOST));
        }
        reason
    }
}

/// Read the answer in `output`. Hosts report errors with HTTP 200, and the CLIs then fail although
/// they print data.
pub(super) fn read_answer(
    cli: &str,
    host: &RemoteHost,
    output: &CommandOutput,
) -> Result<Answer, RemoteError> {
    if output.stdout.len() > MAX_ANSWER_BYTES {
        let message = format!("the answer of {} is too long", host.host);
        return Err(RemoteError::Failed(message));
    }
    let parsed = serde_json::from_str::<Value>(&output.stdout);
    let errors = match &parsed {
        Ok(body) => body["errors"].as_array().cloned().unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let messages: Vec<String> = errors.iter().map(error_message).collect();
    let answer = |data| Answer {
        data,
        errors: messages.iter().map(|m| safe_text(m)).collect(),
        error_types: errors.iter().map(error_type).collect(),
        error_paths: errors.iter().map(error_path).collect(),
        unknown_fields: errors.iter().filter_map(unknown_field).collect(),
    };
    if errors.iter().any(is_rate_limit) {
        return Err(RemoteError::RateLimited {
            host: host.host.clone(),
            detail: safe_text(&messages.join("\n")),
        });
    }
    match parsed {
        Ok(mut body) if body["data"].is_object() && (output.success || !errors.is_empty()) => {
            Ok(answer(body["data"].take()))
        }
        Ok(_) if errors.iter().any(|e| unknown_field(e).is_some()) => Ok(answer(Value::Null)),
        Err(e) if output.success => {
            let message = format!("invalid JSON from {cli}: {e}");
            Err(RemoteError::Failed(safe_text(&message)))
        }
        // Only what the CLI and the host say about the failure. The rest of the answer can hold
        // titles, and those can say anything.
        _ => {
            let reason = format!("{}\n{}", output.stderr, messages.join("\n"));
            Err(classify_call(cli, host, &reason))
        }
    }
}

fn classify_call(cli: &str, host: &RemoteHost, reason: &str) -> RemoteError {
    let reason = match reason.trim() {
        "" => "the host gave no data and no reason",
        reason => reason,
    };
    match classify_failure(cli, &host.host, ENDPOINT, reason, "") {
        // The host has no GraphQL. A caller would take it for a merge request that is gone.
        RemoteError::NotFound(_) => {
            RemoteError::Failed(format!("{cli} api {ENDPOINT}: {}", safe_text(reason)))
        }
        error => error,
    }
}

fn error_message(error: &Value) -> String {
    match error["message"].as_str() {
        Some(message) => message.to_string(),
        None => "an error without a message".to_string(),
    }
}

fn error_type(error: &Value) -> String {
    error["type"].as_str().unwrap_or_default().to_string()
}

fn error_path(error: &Value) -> Vec<Value> {
    error["path"].as_array().cloned().unwrap_or_default()
}

/// GitHub answers with HTTP 200, and perhaps with a part of the data.
fn is_rate_limit(error: &Value) -> bool {
    matches!(error_type(error).as_str(), "RATE_LIMITED" | "RATE_LIMIT")
}

fn unknown_field(error: &Value) -> Option<String> {
    let details = &error["extensions"];
    if details["code"].as_str() != Some("undefinedField") {
        return None;
    }
    details["fieldName"].as_str().map(str::to_string)
}
