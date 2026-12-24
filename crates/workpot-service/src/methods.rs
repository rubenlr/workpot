use crate::protocol::{ErrorBody, Hello, PROTOCOL_VERSION, RepoList, error_code, method};
use crate::server::Shared;
use serde::Serialize;
use serde_json::{Value, json};
use workpot_core::WorkpotError;

/// Run one method. Stopping the service is up to the connection, after it has answered.
pub(crate) fn call(shared: &Shared, name: &str) -> Result<Value, ErrorBody> {
    match name {
        method::HELLO => to_result(&Hello {
            service_version: crate::version().to_string(),
            protocol: PROTOCOL_VERSION,
            pid: std::process::id(),
            started_at: shared.started_at,
        }),
        method::SHUTDOWN => Ok(json!({})),
        method::REPOS_LIST => to_result(&RepoList {
            repos: shared.state.list_repos().map_err(core_error)?,
        }),
        unknown => Err(ErrorBody::new(
            error_code::UNKNOWN_METHOD,
            format!(
                "workpot service {} has no method {unknown:?}",
                crate::version()
            ),
        )),
    }
}

fn to_result(value: &impl Serialize) -> Result<Value, ErrorBody> {
    serde_json::to_value(value).map_err(|e| internal(&e))
}

fn core_error(error: WorkpotError) -> ErrorBody {
    internal(&error)
}

fn internal(error: &dyn std::error::Error) -> ErrorBody {
    log::error!("request failed: {error}");
    ErrorBody::new(error_code::INTERNAL, error.to_string())
}
