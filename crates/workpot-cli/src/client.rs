//! Connects a command to the service, and starts the service when none runs.

use crate::autostart::Autostart;
use anyhow::{Context, anyhow};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::infra::paths;
use workpot_service::protocol::{ErrorBody, PROTOCOL_VERSION, error_code};
use workpot_service::{Client, ClientError};

/// How long a service may take to answer, and how long a new one may take to get there.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

const RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// A client of a service that has just answered.
///
/// Only getting here has a time limit. What the command then asks for, such as a sync, may take
/// minutes.
pub fn connect() -> anyhow::Result<Client> {
    connect_or_start().context("failed to open workpot")
}

fn connect_or_start() -> anyhow::Result<Client> {
    let socket = paths::service_socket_file()?;
    let mut autostart: Option<Autostart> = None;
    let mut deadline = Instant::now() + HELLO_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match Client::greet(&socket, left) {
            Ok((client, hello)) => {
                if let Some(autostart) = autostart {
                    autostart.settle(hello.pid, deadline);
                }
                return Ok(client);
            }
            // Missing, left behind by a crash, or just stopping.
            Err(ClientError::NotRunning(_) | ClientError::Disconnected) => {
                let on_its_way = match &mut autostart {
                    Some(started) => started.is_promising()?,
                    None => {
                        deadline = Instant::now() + HELLO_TIMEOUT;
                        false
                    }
                };
                if !on_its_way {
                    autostart = Some(Autostart::begin()?);
                }
            }
            Err(ClientError::Service(e)) if e.code == error_code::TOO_MANY_CONNECTIONS => {}
            Err(ClientError::TimedOut) => return Err(no_answer(autostart.as_ref())),
            Err(e) => return Err(explain(e)),
        }
        if Instant::now() >= deadline {
            return Err(no_answer(autostart.as_ref()));
        }
        thread::sleep(RETRY_INTERVAL);
    }
}

fn no_answer(autostart: Option<&Autostart>) -> anyhow::Error {
    let seconds = HELLO_TIMEOUT.as_secs();
    match autostart {
        Some(autostart) => autostart.failure(&format!(
            "the service did not start within {seconds} seconds"
        )),
        None => anyhow!(
            "the service did not answer within {seconds} seconds; end its process and try again"
        ),
    }
}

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

fn other_protocol(error: &ErrorBody) -> String {
    let version = error.service_version.as_deref().unwrap_or("(unknown)");
    let spoken = error.protocol.map_or_else(
        || "another protocol".to_string(),
        |p| format!("protocol {p}"),
    );
    format!(
        "workpot service {version} speaks {spoken}, but workpot {} needs protocol \
         {PROTOCOL_VERSION}; restart the service with `brew services restart workpot`, or stop it \
         with `workpot serve --stop` and try again",
        workpot_service::version()
    )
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
    fn other_errors_keep_their_message() {
        let body = ErrorBody::new(error_code::INTERNAL, "disk full");
        assert_eq!(explain(ClientError::Service(body)).to_string(), "disk full");
    }
}
