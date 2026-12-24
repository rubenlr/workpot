//! `workpot status`: asks the service, and tells what is wrong when it gives no answer.

use crate::errors::{older_build, other_protocol, other_version};
use crate::{format_ago, unix_now_secs};
use std::path::Path;
use std::process::ExitCode;
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::infra::paths;
use workpot_core::services::catalog_status::{RepoCounts, SyncResult};
use workpot_service::protocol::{Hello, Problem, Status, SyncStatus, error_code, problem_code};
use workpot_service::report::{ServiceReport, ServiceState, StatusReport};
use workpot_service::{Client, ClientError, ServiceLock};

/// For everything together. A healthy service needs a few milliseconds, and one that is starting
/// or stopping mostly less than a second.
const TIME_LIMIT: Duration = Duration::from_secs(3);

const RETRY_INTERVAL: Duration = Duration::from_millis(20);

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
        print!("{}", format_report(&report, unix_now_secs()));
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
                Ok(false) => return report(service(socket, ServiceState::NotRunning), None),
                Err(e) => {
                    let problem = Problem::new(problem_code::SERVICE_UNREACHABLE, in_full(e));
                    return report(service(socket, ServiceState::Unreachable), Some(problem));
                }
            }
        }
        if !may_pass(&error) || time_left().is_zero() {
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

fn told(socket: &Path, hello: &Hello, status: Status) -> StatusReport {
    let mut problems = status.problems;
    if hello.service_version != workpot_service::version() {
        let message = other_version(&hello.service_version);
        problems.insert(
            0,
            Problem::new(problem_code::SERVICE_VERSION_DIFFERS, message),
        );
    }
    StatusReport {
        service: greeted(socket, ServiceState::Running, Some(hello)),
        sync: Some(status.sync),
        catalog: Some(status.catalog),
        problems,
    }
}

fn not_told(socket: &Path, lock: &Path, hello: Option<&Hello>, error: ClientError) -> StatusReport {
    let (state, code, message) = match error {
        ClientError::Service(e) if e.code == error_code::UNSUPPORTED_PROTOCOL => {
            let message = other_protocol(&e);
            let service = ServiceReport {
                version: e.service_version,
                protocol: e.protocol,
                ..service(socket, ServiceState::Running)
            };
            let problem = Problem::new(problem_code::SERVICE_INCOMPATIBLE, message);
            return report(service, Some(problem));
        }
        ClientError::Service(e) => match e.code.as_str() {
            error_code::UNKNOWN_METHOD => (
                ServiceState::Running,
                problem_code::SERVICE_OUTDATED,
                older_build(),
            ),
            error_code::STOPPING => not_listening(socket, lock),
            error_code::TOO_MANY_CONNECTIONS => (
                ServiceState::Unresponsive,
                problem_code::SERVICE_UNRESPONSIVE,
                e.message,
            ),
            _ => (
                ServiceState::Running,
                problem_code::STATUS_FAILED,
                format!("the service could not tell its status: {}", e.message),
            ),
        },
        ClientError::NotRunning(_) => not_listening(socket, lock),
        ClientError::TimedOut | ClientError::Disconnected | ClientError::InvalidResponse(_) => (
            ServiceState::Unresponsive,
            problem_code::SERVICE_UNRESPONSIVE,
            format!(
                "{}; if this goes on, end the process of the service",
                in_full(error)
            ),
        ),
        ClientError::SocketPathTooLong(_)
        | ClientError::Untrusted(_)
        | ClientError::NotPermitted(_)
        | ClientError::Io(_) => (
            ServiceState::Unreachable,
            problem_code::SERVICE_UNREACHABLE,
            in_full(error),
        ),
    };
    report(
        greeted(socket, state, hello),
        Some(Problem::new(code, message)),
    )
}

fn not_listening(socket: &Path, lock: &Path) -> (ServiceState, &'static str, String) {
    let message = format!(
        "a service holds {} but does not listen on {}: it is starting or stopping, or was started \
         with another WORKPOT_SOCKET",
        lock.display(),
        socket.display()
    );
    (
        ServiceState::NotListening,
        problem_code::SERVICE_NOT_LISTENING,
        message,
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
        problems: problem.into_iter().collect(),
    }
}

fn service(socket: &Path, state: ServiceState) -> ServiceReport {
    greeted(socket, state, None)
}

fn greeted(socket: &Path, state: ServiceState, hello: Option<&Hello>) -> ServiceReport {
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

fn format_report(report: &StatusReport, now: i64) -> String {
    let mut lines = vec![format_service(&report.service)];
    if let Some(sync) = &report.sync {
        lines.extend(format_sync(sync, now));
    }
    if let Some(catalog) = &report.catalog {
        lines.extend(format_catalog(catalog));
    }
    if !report.problems.is_empty() {
        lines.push("problems:".to_string());
        let messages = report.problems.iter().map(|problem| &problem.message);
        lines.extend(messages.map(|message| item(message)));
    }
    lines.join("\n") + "\n"
}

/// A line of a list. Further lines of `text` do not look like items of their own.
fn item(text: &str) -> String {
    format!("  {}", text.replace('\n', "\n    "))
}

fn format_service(service: &ServiceReport) -> String {
    let state = match service.state {
        ServiceState::Running => "running",
        ServiceState::NotRunning => "not running (other commands start it when they need it)",
        ServiceState::NotListening => "not listening",
        ServiceState::Unresponsive => "not responding",
        ServiceState::Unreachable => "not reachable",
    };
    let details: Vec<String> = [
        service.version.as_ref().map(|v| format!("version {v}")),
        service.pid.map(|pid| format!("pid {pid}")),
        service
            .uptime_seconds
            .map(|secs| format!("up {}", format_ago(secs))),
    ]
    .into_iter()
    .flatten()
    .collect();
    if details.is_empty() {
        format!("service: {state}")
    } else {
        format!("service: {state} ({})", details.join(", "))
    }
}

fn format_sync(sync: &SyncStatus, now: i64) -> Vec<String> {
    let ago = |at: i64| format_ago((now - at).max(0));
    let mut lines = vec![sync.running.as_ref().map_or_else(
        || "running sync: none".to_string(),
        |run| format!("running sync: {}, for {}", run.scope, ago(run.started_at)),
    )];
    let last = |what: &str, status: Option<SyncResult>, at: Option<i64>| match (status, at) {
        (Some(status), Some(at)) => {
            format!("last {what}: {} {} ago", format_result(status), ago(at))
        }
        _ => format!("last {what}: never"),
    };
    let local = sync.last_local.as_ref();
    lines.push(last(
        "local sync",
        local.map(|run| run.status),
        local.map(|run| run.finished_at),
    ));
    lines.extend(sync.last_remote.iter().map(|run| {
        let what = format!("sync of remote {}", run.remote);
        last(&what, run.status, run.finished_at)
    }));
    lines
}

fn format_result(result: SyncResult) -> &'static str {
    match result {
        SyncResult::Ok => "ok",
        SyncResult::Error => "error",
    }
}

fn format_catalog(catalog: &RepoCounts) -> Vec<String> {
    let mut lines = vec![format!(
        "repos: {} ({} dirty, {} ahead, {} behind, {} with git errors)",
        catalog.repos,
        catalog.dirty,
        catalog.ahead,
        catalog.behind,
        catalog.git_errors.len()
    )];
    if !catalog.git_errors.is_empty() {
        lines.push("git errors:".to_string());
        lines.extend(
            catalog
                .git_errors
                .iter()
                .map(|error| item(&format!("{}: {}", error.path, error.message))),
        );
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use workpot_core::services::catalog_status::{LocalSyncRun, RemoteSyncRun, RepoGitError};
    use workpot_service::protocol::RunningSync;

    fn healthy() -> StatusReport {
        let hello = Hello {
            service_version: "1.2.3".to_string(),
            protocol: 1,
            pid: 42,
            started_at: unix_now_secs(),
        };
        let mut service = greeted(Path::new("/s"), ServiceState::Running, Some(&hello));
        service.uptime_seconds = Some(7200);
        StatusReport {
            service,
            sync: Some(SyncStatus {
                running: None,
                last_local: None,
                last_remote: Vec::new(),
            }),
            catalog: Some(RepoCounts {
                repos: 0,
                dirty: 0,
                ahead: 0,
                behind: 0,
                git_errors: Vec::new(),
            }),
            problems: Vec::new(),
        }
    }

    #[test]
    fn text_of_a_new_service_is_short() {
        assert_eq!(
            format_report(&healthy(), 1000),
            "service: running (version 1.2.3, pid 42, up 2h)\n\
             running sync: none\n\
             last local sync: never\n\
             repos: 0 (0 dirty, 0 ahead, 0 behind, 0 with git errors)\n"
        );
    }

    #[test]
    fn text_names_syncs_git_errors_and_problems() {
        let mut report = healthy();
        report.sync = Some(SyncStatus {
            running: Some(RunningSync {
                scope: "full".to_string(),
                started_at: 990,
            }),
            last_local: Some(LocalSyncRun {
                status: SyncResult::Ok,
                started_at: 800,
                finished_at: 880,
                error: None,
            }),
            last_remote: vec![
                RemoteSyncRun {
                    remote: "platform".to_string(),
                    status: Some(SyncResult::Error),
                    // The clock was set back since.
                    finished_at: Some(2000),
                    error: Some("boom".to_string()),
                },
                RemoteSyncRun {
                    remote: "tools".to_string(),
                    status: None,
                    finished_at: None,
                    error: None,
                },
            ],
        });
        report.catalog = Some(RepoCounts {
            repos: 9,
            dirty: 3,
            ahead: 2,
            behind: 4,
            git_errors: vec![RepoGitError {
                path: "/code/a".to_string(),
                name: "a".to_string(),
                message: "one\ntwo".to_string(),
            }],
        });
        report.problems = vec![Problem::new(problem_code::REMOTE_SYNC_FAILED, "boom")];

        assert_eq!(
            format_report(&report, 1000),
            "service: running (version 1.2.3, pid 42, up 2h)\n\
             running sync: full, for 10s\n\
             last local sync: ok 2m ago\n\
             last sync of remote platform: error 0s ago\n\
             last sync of remote tools: never\n\
             repos: 9 (3 dirty, 2 ahead, 4 behind, 1 with git errors)\n\
             git errors:\n\
             \x20 /code/a: one\n\
             \x20   two\n\
             problems:\n\
             \x20 boom\n"
        );
    }
}
