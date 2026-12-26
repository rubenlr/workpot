//! `workpot status`: asks the service, and tells what is wrong when it gives no answer.

use crate::errors::{older_build, other_protocol, other_version};
use crate::status_display::format_status;
use crate::unix_now_secs;
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::infra::paths;
use workpot_core::printable;
use workpot_service::protocol::{Hello, Problem, Status, error_code, problem_code};
use workpot_service::report::{ServiceReport, ServiceState, StatusReport};
use workpot_service::{Client, ClientError, ServiceLock};

/// For everything together. A healthy service needs a few milliseconds, and one that is starting
/// or stopping mostly less than a second.
const TIME_LIMIT: Duration = Duration::from_secs(3);

const RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// With less time left, another try would only end in a timeout and hide the real reason.
const SHORTEST_TRY: Duration = Duration::from_millis(200);

/// There is a service, but it has not told its status.
const EXIT_STATUS_UNKNOWN: u8 = 3;

pub fn run(json: bool) -> anyhow::Result<ExitCode> {
    let report = ask(
        &paths::service_socket_file()?,
        &paths::service_lock_file()?,
        Instant::now() + TIME_LIMIT,
    );
    if json {
        println!("{}", report.to_json()?);
    } else {
        print!("{}", format_status(&report, unix_now_secs()));
    }
    let is_known = report.catalog.is_some() || report.service.state == ServiceState::NotRunning;
    Ok(if is_known {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_STATUS_UNKNOWN)
    })
}

fn ask(socket: &Path, lock: &Path, deadline: Instant) -> StatusReport {
    loop {
        let time_left = || deadline.saturating_duration_since(Instant::now());
        let (error, hello) = match Client::greet(socket, time_left()) {
            Ok((mut client, hello)) => match client.status(time_left()) {
                Ok(status) => return told(socket, &hello, status),
                Err(e) => (e, Some(hello)),
            },
            Err(e) => (e, None),
        };
        if matches!(error, ClientError::NotRunning(_)) {
            match ServiceLock::is_held(lock) {
                Ok(true) => {}
                Ok(false) => return report(service(socket, ServiceState::NotRunning, None), None),
                Err(e) => {
                    let (state, problem) = unreachable(e);
                    return report(service(socket, state, None), Some(problem));
                }
            }
        }
        if !may_pass(&error) || time_left() < SHORTEST_TRY {
            return not_told(socket, lock, hello.as_ref(), error);
        }
        thread::sleep(RETRY_INTERVAL);
    }
}

/// Whether the next try may go better: the service is starting, stopping or busy.
fn may_pass(error: &ClientError) -> bool {
    match error {
        ClientError::NotRunning(_) | ClientError::Disconnected => true,
        ClientError::Service(e) => {
            [error_code::STOPPING, error_code::TOO_MANY_CONNECTIONS].contains(&e.code.as_str())
        }
        _ => false,
    }
}

fn is_other_version(hello: &Hello) -> bool {
    hello.service_version != workpot_service::version()
}

fn told(socket: &Path, hello: &Hello, status: Status) -> StatusReport {
    let mut problems = status.problems;
    if is_other_version(hello) {
        let message = other_version(&hello.service_version);
        problems.insert(
            0,
            Problem::new(problem_code::SERVICE_VERSION_DIFFERS, message),
        );
    }
    StatusReport {
        service: service(socket, ServiceState::Running, Some(hello)),
        sync: Some(status.sync),
        catalog: Some(status.catalog),
        merge_request_hosts: status.merge_request_hosts,
        notifications: status.notifications,
        problems,
    }
}

fn not_told(socket: &Path, lock: &Path, hello: Option<&Hello>, error: ClientError) -> StatusReport {
    let refusal = match &error {
        ClientError::Service(e) if e.code == error_code::UNSUPPORTED_PROTOCOL => Some(e.clone()),
        _ => None,
    };
    let (state, problem) = match (&error, hello) {
        // It has answered, but in a form that only its own version understands.
        (ClientError::InvalidResponse(reason), Some(hello)) if is_other_version(hello) => {
            let message = format!("{} ({reason})", other_version(&hello.service_version));
            (
                ServiceState::Running,
                Problem::new(problem_code::SERVICE_VERSION_DIFFERS, message),
            )
        }
        _ => diagnose(error, socket, lock),
    };
    let mut service = service(socket, state, hello);
    if let Some(refused) = refusal {
        service.version = refused.service_version;
        service.protocol = refused.protocol;
    }
    report(service, Some(problem))
}

fn diagnose(error: ClientError, socket: &Path, lock: &Path) -> (ServiceState, Problem) {
    match error {
        ClientError::NotRunning(_) => not_listening(socket, lock),
        ClientError::Service(e) => match e.code.as_str() {
            error_code::STOPPING => not_listening(socket, lock),
            error_code::TOO_MANY_CONNECTIONS => unresponsive(&printable(&e.message)),
            error_code::UNSUPPORTED_PROTOCOL => (
                ServiceState::Running,
                Problem::new(problem_code::SERVICE_INCOMPATIBLE, other_protocol(&e)),
            ),
            error_code::UNKNOWN_METHOD => (
                ServiceState::Running,
                Problem::new(problem_code::SERVICE_OUTDATED, older_build()),
            ),
            _ => (
                ServiceState::Running,
                Problem::new(
                    problem_code::STATUS_FAILED,
                    format!(
                        "the service could not tell its status: {}",
                        printable(&e.message)
                    ),
                ),
            ),
        },
        ClientError::TimedOut | ClientError::Disconnected | ClientError::InvalidResponse(_) => {
            unresponsive(&in_full(error))
        }
        ClientError::SocketPathTooLong(_)
        | ClientError::Untrusted(_)
        | ClientError::NotPermitted(_)
        | ClientError::Io(_) => unreachable(error),
    }
}

fn not_listening(socket: &Path, lock: &Path) -> (ServiceState, Problem) {
    let message = format!(
        "a service holds {} but does not listen on {}: it is starting or stopping, it is \
         suspended, or it was started with another WORKPOT_SOCKET",
        lock.display(),
        socket.display()
    );
    (
        ServiceState::NotListening,
        Problem::new(problem_code::SERVICE_NOT_LISTENING, message),
    )
}

fn unresponsive(reason: &str) -> (ServiceState, Problem) {
    let message = format!("{reason}; if this goes on, end the process of the service");
    (
        ServiceState::Unresponsive,
        Problem::new(problem_code::SERVICE_UNRESPONSIVE, message),
    )
}

fn unreachable(error: impl Into<anyhow::Error>) -> (ServiceState, Problem) {
    (
        ServiceState::Unreachable,
        Problem::new(problem_code::SERVICE_UNREACHABLE, in_full(error)),
    )
}

fn in_full(error: impl Into<anyhow::Error>) -> String {
    format!("{:#}", error.into())
}

fn report(service: ServiceReport, problem: Option<Problem>) -> StatusReport {
    StatusReport {
        service,
        sync: None,
        catalog: None,
        merge_request_hosts: None,
        notifications: None,
        problems: problem.into_iter().collect(),
    }
}

fn service(socket: &Path, state: ServiceState, hello: Option<&Hello>) -> ServiceReport {
    ServiceReport {
        state,
        socket: socket.to_path_buf(),
        version: hello.map(|hello| hello.service_version.clone()),
        protocol: hello.map(|hello| hello.protocol),
        pid: hello.map(|hello| hello.pid),
        started_at: hello.map(|hello| hello.started_at),
        // Not negative when somebody has set the clock back.
        uptime_seconds: hello.map(|hello| (unix_now_secs() - hello.started_at).max(0)),
    }
}
