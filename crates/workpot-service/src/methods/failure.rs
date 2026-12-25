//! Errors of the core as the client sees them.

use crate::protocol::{ErrorBody, error_code};
use std::error::Error;
use workpot_core::{ResolveError, WorkpotError};

pub(super) trait Failure<T> {
    fn or_fail(self) -> Result<T, ErrorBody>;
}

impl<T> Failure<T> for Result<T, WorkpotError> {
    fn or_fail(self) -> Result<T, ErrorBody> {
        self.map_err(|e| {
            let (code, detail) = classify(&e);
            ErrorBody {
                detail,
                ..ErrorBody::new(code, with_causes(&e))
            }
        })
    }
}

impl<T> Failure<T> for Result<T, ResolveError> {
    fn or_fail(self) -> Result<T, ErrorBody> {
        self.or_else(|e| match e {
            ResolveError::NotFound(_) => Err(ErrorBody::new(error_code::NOT_FOUND, e.to_string())),
            ResolveError::Ambiguous(_) => {
                Err(ErrorBody::new(error_code::INVALID_INPUT, e.to_string()))
            }
            ResolveError::List(_) => Err(ErrorBody::new(error_code::INTERNAL, with_causes(&e))),
            ResolveError::Core(e) => Err(e).or_fail(),
        })
    }
}

/// The message as `{:#}` of `anyhow` prints it, which is what the CLI shows.
fn with_causes(error: &dyn Error) -> String {
    let mut message = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        message.push_str(": ");
        message.push_str(&error.to_string());
        cause = error.source();
    }
    message
}

/// Code and [`ErrorBody::detail`]. Lists every variant, so that a new one gets a decision.
fn classify(error: &WorkpotError) -> (&'static str, Option<String>) {
    let (code, detail) = match error {
        WorkpotError::Config(detail) => (error_code::INVALID_CONFIG, detail),
        WorkpotError::NotFound(detail) => (error_code::NOT_FOUND, detail),
        WorkpotError::InvalidInput(detail) => (error_code::INVALID_INPUT, detail),
        WorkpotError::InvalidPath(detail) => (error_code::INVALID_PATH, detail),
        WorkpotError::AlreadyRegistered(detail) => (error_code::ALREADY_REGISTERED, detail),
        WorkpotError::LimitsExceeded(detail) => (error_code::LIMITS_EXCEEDED, detail),
        WorkpotError::WatchRootNotFound(detail) => (error_code::WATCH_ROOT_NOT_FOUND, detail),
        WorkpotError::WatchRootAlreadyExists(detail) => {
            (error_code::WATCH_ROOT_ALREADY_EXISTS, detail)
        }
        WorkpotError::ConversionPreflight(detail) => (error_code::CONVERSION_PREFLIGHT, detail),
        WorkpotError::ConversionFailed(detail) => (error_code::CONVERSION_FAILED, detail),
        WorkpotError::CloneFailed(detail) => (error_code::CLONE_FAILED, detail),
        WorkpotError::SwitchRefused(detail) => (error_code::SWITCH_REFUSED, detail),
        WorkpotError::GitFailed(detail) => (error_code::GIT_FAILED, detail),
        WorkpotError::NotGitRepo(_) => return (error_code::NOT_A_GIT_REPO, None),
        WorkpotError::FailedAfterPruning { cause, .. } => return classify(cause),
        WorkpotError::Cancelled => return (error_code::CANCELLED, None),
        WorkpotError::PinCapExceeded { .. } => return (error_code::PIN_CAP_EXCEEDED, None),
        WorkpotError::LocalCatalogSyncCapExceeded { .. } => {
            return (error_code::SYNC_CAP_EXCEEDED, None);
        }
        WorkpotError::Database(_)
        | WorkpotError::Migration(_)
        | WorkpotError::IncompatibleDatabase(_)
        | WorkpotError::Io(_)
        | WorkpotError::PathsUnavailable
        | WorkpotError::GitUnavailable(_)
        | WorkpotError::Remote(_) => return (error_code::INTERNAL, None),
    };
    (code, Some(detail.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use workpot_core::infra::remote_provider::RemoteError;

    fn failure(error: WorkpotError) -> ErrorBody {
        Err::<(), _>(error).or_fail().expect_err("an error")
    }

    #[test]
    fn errors_the_cli_words_itself_carry_their_detail() {
        for (error, code, message) in [
            (
                WorkpotError::NotFound("x".into()),
                "not_found",
                "repository not found: x",
            ),
            (
                WorkpotError::InvalidInput("x".into()),
                "invalid_input",
                "invalid input: x",
            ),
            (
                WorkpotError::ConversionPreflight("x".into()),
                "conversion_preflight",
                "conversion preflight failed: x",
            ),
            (
                WorkpotError::ConversionFailed("x".into()),
                "conversion_failed",
                "conversion failed: x",
            ),
        ] {
            let body = failure(error);
            assert_eq!(body.code, code);
            assert_eq!(body.message, message);
            assert_eq!(body.detail.as_deref(), Some("x"));
        }
    }

    #[test]
    fn caps_have_their_own_codes() {
        let pins = failure(WorkpotError::PinCapExceeded { max: 5 });
        assert_eq!(pins.code, "pin_cap_exceeded");
        assert_eq!(pins.message, "pin cap exceeded: max 5 pinned repos");

        let repos = failure(WorkpotError::LocalCatalogSyncCapExceeded {
            projected: 3,
            max: 2,
        });
        assert_eq!(repos.code, "sync_cap_exceeded");
    }

    #[test]
    fn errors_that_the_caller_cannot_change_are_internal() {
        for error in [
            WorkpotError::IncompatibleDatabase("x".into()),
            WorkpotError::GitUnavailable("x".into()),
            WorkpotError::Remote(RemoteError::Failed("x".into())),
            WorkpotError::PathsUnavailable,
        ] {
            let message = error.to_string();
            let body = failure(error);
            assert_eq!((body.code.as_str(), body.detail), ("internal", None));
            assert!(body.message.starts_with(&message), "{}", body.message);
        }
    }

    #[test]
    fn message_names_the_causes_like_anyhow_does() {
        let body = failure(WorkpotError::Io(std::io::Error::other("disk full")));
        assert_eq!(body.code, "internal");
        assert_eq!(body.message, "io error: disk full: disk full");

        let listing = ResolveError::List(WorkpotError::InvalidPath("x".into()));
        let body = Err::<(), _>(listing).or_fail().expect_err("an error");
        assert_eq!(body.message, "failed to list repos: invalid path: x");
    }
}
