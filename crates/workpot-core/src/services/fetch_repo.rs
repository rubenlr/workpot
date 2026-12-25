use crate::infra::unattended::{self, Patience};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Longer than any fetch that gets somewhere. Ends one whose connection is dead.
const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);

/// Fetch remotes for a single repo using `fetch_cmd` template (`{path}` substituted).
///
/// Empty/whitespace `fetch_cmd` is a no-op (`Ok(())`). Soft-fails with `Err(String)` so
/// callers can log and continue (e.g. during batch git refresh).
///
/// Before running the command, verifies each remote has a multi-branch fetch refspec
/// (`+refs/heads/*:refs/remotes/<name>/*`) and rewrites missing/single-branch mappings
/// left behind by bare conversion.
pub fn fetch_repo(path: &Path, fetch_cmd: &str) -> Result<(), String> {
    fetch_while_wanted(path, fetch_cmd, &|| true)
}

/// As [`fetch_repo`], but stops the command when it is not `wanted` any more.
pub(crate) fn fetch_while_wanted(
    path: &Path,
    fetch_cmd: &str,
    wanted: &dyn Fn() -> bool,
) -> Result<(), String> {
    if fetch_cmd.trim().is_empty() {
        return Ok(());
    }
    if let Err(e) = crate::infra::git::ensure_repo_fetch_refspecs(path) {
        log::warn!(
            "could not verify fetch refspecs for {}: {e}",
            path.display()
        );
    }
    let (program, args) =
        crate::services::path_cmd_template::build_path_cmd_template(fetch_cmd, path, "fetch")?;
    let mut cmd = Command::new(&program);
    crate::infra::git::prepare_git_command(&mut cmd, &program);
    unattended::forbid_questions(&mut cmd);
    unattended::expect_nobody(&mut cmd);
    unattended::use_ssh_batch_mode(&mut cmd, Some(path));
    cmd.args(&args);
    let patience = Patience {
        limit: TIME_LIMIT,
        wanted,
    };
    let finished = unattended::run_within(cmd, patience)
        .map_err(|e| format!("failed to run fetch for {}: {e}", path.display()))?;
    if finished.status.success() {
        return Ok(());
    }
    let detail = if finished.printed.is_empty() {
        finished.status.to_string()
    } else {
        finished.printed
    };
    Err(format!("fetch failed for {}: {detail}", path.display()))
}
