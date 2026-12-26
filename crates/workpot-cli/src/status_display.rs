//! Text of `workpot status`.

use crate::format_ago;
use crate::mr_display::format_last_poll;
use workpot_core::printable;
use workpot_core::services::catalog_status::{RepoCounts, SyncResult};
use workpot_service::protocol::SyncStatus;
use workpot_service::report::{ServiceReport, ServiceState, StatusReport};

pub fn format_status(report: &StatusReport, now: i64) -> String {
    let mut lines = vec![format_service(&report.service)];
    if let Some(sync) = &report.sync {
        lines.extend(format_sync(sync, now));
    }
    let hosts = report.merge_request_hosts.iter().flatten();
    lines.extend(hosts.filter_map(|host| format_last_poll(host, now)));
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

/// A line of a list. Further lines of `text` do not look like items of their own, and what a
/// folder name holds does not reach the terminal as an escape sequence.
fn item(text: &str) -> String {
    format!("  {}", printable(text).replace('\n', "\n    "))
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
    use workpot_service::protocol::{Problem, RunningSync, problem_code};

    fn healthy() -> StatusReport {
        StatusReport {
            service: ServiceReport {
                state: ServiceState::Running,
                socket: "/s".into(),
                version: Some("1.2.3".to_string()),
                protocol: Some(1),
                pid: Some(42),
                started_at: Some(1),
                uptime_seconds: Some(7200),
            },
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
            merge_request_hosts: Some(Vec::new()),
            problems: Vec::new(),
        }
    }

    #[test]
    fn text_of_a_new_service_is_short() {
        assert_eq!(
            format_status(&healthy(), 1000),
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
                path: "/code/\u{1b}[31ma".to_string(),
                name: "a".to_string(),
                message: "one\ntwo".to_string(),
            }],
        });
        report.problems = vec![Problem::new(problem_code::REMOTE_SYNC_FAILED, "boom")];

        assert_eq!(
            format_status(&report, 1000),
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
