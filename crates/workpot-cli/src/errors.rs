//! Errors of the service in the words of the CLI.

use anyhow::anyhow;
use std::fmt;
use workpot_service::ClientError;
use workpot_service::protocol::{ErrorBody, PROTOCOL_VERSION, error_code};

/// IDE launch failure (exit 2), distinct from repo-not-found (exit 1 via anyhow).
#[derive(Debug)]
pub struct LaunchFailed(pub String);

impl fmt::Display for LaunchFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "launch failed: {}", self.0)
    }
}

impl std::error::Error for LaunchFailed {}

/// The error as the user should see it. A service of another version cannot know how this one
/// wants it replaced.
pub fn explain(error: ClientError) -> anyhow::Error {
    match error {
        ClientError::Service(e) if e.code == error_code::UNSUPPORTED_PROTOCOL => {
            anyhow!(other_protocol(&e))
        }
        other => other.into(),
    }
}

const RESTART_SERVICE: &str = "restart the service with `brew services restart workpot`, or stop \
                               it with `workpot serve --stop` and try again";

/// What to do about the error of a command, where the error itself does not say it.
pub fn hint(error: &anyhow::Error) -> Option<String> {
    let refused = error.chain().find_map(|cause| match cause.downcast_ref() {
        Some(ClientError::Service(refused)) => Some(refused),
        _ => None,
    })?;
    (refused.code == error_code::UNKNOWN_METHOD).then(older_build)
}

pub fn older_build() -> String {
    format!(
        "the running service is an older build than this workpot {}; {RESTART_SERVICE}",
        workpot_service::version()
    )
}

/// For a service that still understands this program.
pub fn other_version(running: &str) -> String {
    format!(
        "the running service is workpot {running}, but this is workpot {}; {RESTART_SERVICE}",
        workpot_service::version()
    )
}

pub fn other_protocol(error: &ErrorBody) -> String {
    let version = error.service_version.as_deref().unwrap_or("(unknown)");
    let spoken = error.protocol.map_or_else(
        || "another protocol".to_string(),
        |p| format!("protocol {p}"),
    );
    format!(
        "workpot service {version} speaks {spoken}, but workpot {} needs protocol \
         {PROTOCOL_VERSION}; {RESTART_SERVICE}",
        workpot_service::version()
    )
}

/// The error of a request, where `reword` may have a message for it from its code and detail.
fn map_error(
    error: ClientError,
    reword: impl FnOnce(&str, &str) -> Option<String>,
) -> anyhow::Error {
    let reworded = match &error {
        ClientError::Service(ErrorBody {
            code,
            detail: Some(detail),
            ..
        }) => reword(code, detail),
        _ => None,
    };
    reworded.map_or_else(|| error.into(), anyhow::Error::msg)
}

pub fn map_remote_error(error: ClientError) -> anyhow::Error {
    map_error(error, |code, detail| match code {
        error_code::INVALID_CONFIG | error_code::INVALID_INPUT => Some(format!("error: {detail}")),
        error_code::NOT_FOUND => Some(format!("error: not found: {detail}")),
        _ => None,
    })
}

pub fn map_clone_error(error: ClientError, identifier: &str) -> anyhow::Error {
    map_error(error, |code, _| {
        (code == error_code::NOT_FOUND).then(|| {
            format!(
                "remote repo not found: {identifier} (run `workpot sync remote` to refresh the index)"
            )
        })
    })
}

/// What the service refuses after it has found the repo counts as a failed launch.
pub fn map_open_error(error: ClientError) -> anyhow::Error {
    match error {
        ClientError::Service(e) if e.code != error_code::UNKNOWN_METHOD => {
            LaunchFailed(e.message).into()
        }
        other => other.into(),
    }
}

pub fn map_tag_error(error: ClientError) -> anyhow::Error {
    map_error(error, |code, detail| {
        let rule = if code != error_code::INVALID_INPUT {
            return None;
        } else if detail.contains("must not contain '#'") {
            "tag may not contain '#'"
        } else if detail.contains("exceeds 64 characters") {
            "tag too long (max 64 chars)"
        } else if detail.contains("must not be empty") {
            "tag cannot be empty"
        } else {
            return None;
        };
        Some(rule.to_string())
    })
}

pub fn map_pin_error(error: ClientError) -> anyhow::Error {
    match error {
        ClientError::Service(e) if e.code == error_code::PIN_CAP_EXCEEDED => {
            anyhow!(
                "{}; unpin another one first or raise `max_pinned`",
                e.message
            )
        }
        other => other.into(),
    }
}

/// For input that the core describes well enough itself.
pub fn map_input_error(error: ClientError) -> anyhow::Error {
    map_error(error, |code, detail| {
        (code == error_code::INVALID_INPUT).then(|| detail.to_string())
    })
}

/// `verb` is `pull` or `push`.
pub fn map_git_error(error: ClientError, verb: &str) -> anyhow::Error {
    map_error(error, |code, detail| match code {
        error_code::INVALID_INPUT => Some(detail.to_string()),
        // The remote has answered, so the environment is fine.
        error_code::GIT_FAILED if detail.contains("[rejected]") => {
            Some(format!("{verb} failed:\n{detail}"))
        }
        error_code::GIT_FAILED => Some(format!(
            "{verb} failed:\n{detail}\nhint: git ran in the workpot service, with the PATH and SSH \
             agent of that one and without a terminal; if a hook or the login needs more, run \
             `git {verb}` in the repo yourself"
        )),
        _ => None,
    })
}

pub fn map_convert_error(error: ClientError) -> anyhow::Error {
    map_error(error, |code, detail| match code {
        error_code::CONVERSION_PREFLIGHT => Some(format!("preflight failed: {detail}")),
        error_code::CONVERSION_FAILED => Some(format!("conversion failed: {detail}")),
        _ => None,
    })
}

pub fn map_roots_error(error: ClientError) -> anyhow::Error {
    map_error(error, |code, detail| match code {
        error_code::LIMITS_EXCEEDED | error_code::WATCH_ROOT_NOT_FOUND => Some(detail.to_string()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_protocol_names_the_version_and_the_way_out() {
        let refused = ErrorBody {
            service_version: Some("9.8.7".to_string()),
            protocol: Some(2),
            ..ErrorBody::new(error_code::UNSUPPORTED_PROTOCOL, "from the future")
        };
        let message = explain(ClientError::Service(refused)).to_string();
        for part in [
            "workpot service 9.8.7 speaks protocol 2",
            "needs protocol 1",
            "`brew services restart workpot`",
            "`workpot serve --stop`",
        ] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn only_an_older_service_gets_the_hint_to_restart_it() {
        let refused = |code| ClientError::Service(ErrorBody::new(code, "refused"));
        for map in [
            map_open_error,
            map_tag_error,
            map_pin_error,
            map_input_error,
            |e| map_git_error(e, "push"),
        ] {
            let older = hint(&map(refused(error_code::UNKNOWN_METHOD))).expect("hint");
            assert!(older.contains("restart the service"), "{older}");
            assert_eq!(hint(&map(refused(error_code::INVALID_INPUT))), None);
        }
    }

    #[test]
    fn other_errors_keep_their_message() {
        let body = ErrorBody::new(error_code::INTERNAL, "disk full");
        assert_eq!(explain(ClientError::Service(body)).to_string(), "disk full");
    }
}
