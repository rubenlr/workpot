//! Connects a command to the service, and starts the service when none runs.

use crate::autostart::Autostart;
use crate::errors::explain;
use anyhow::{Context, anyhow};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::infra::paths;
use workpot_service::protocol::error_code;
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
    let deadline = Instant::now() + HELLO_TIMEOUT;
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
                autostart = Some(Autostart::keep_or_begin(autostart.take())?);
            }
            Err(ClientError::Service(e))
                if e.code == error_code::TOO_MANY_CONNECTIONS && Instant::now() < deadline => {}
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
            "the service did not start within {seconds} seconds; if an earlier one is still stopping, \
             try again in a moment"
        )),
        None => anyhow!(
            "the service did not answer within {seconds} seconds; end its process and try again"
        ),
    }
}
