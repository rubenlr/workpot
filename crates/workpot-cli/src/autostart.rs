//! Starts this program as a service that outlives the command.

use anyhow::{Context, anyhow};
use rustix::io::{FdFlags, fcntl_setfd};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::fd::{BorrowedFd, RawFd};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::infra::git::scrub_git_env;
use workpot_core::infra::paths;

/// How `workpot serve` begins the message it ends with. The rest is the reason.
pub const SERVICE_FAILED: &str = "workpot service failed";

/// A larger log is emptied before a new service writes to it.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// How long a service that was not needed is taken as a sign that another one is on its way.
const ANOTHER_ONE_COMES: Duration = Duration::from_millis(200);

/// A `workpot serve --autostart` that this command has started.
pub struct Autostart {
    child: Child,
    log: ServiceLog,
    begun: Instant,
}

impl Autostart {
    /// Wait on for `started`, or begin another one when there is no point in that.
    pub fn keep_or_begin(started: Option<Self>) -> anyhow::Result<Self> {
        if let Some(mut started) = started
            && started.is_promising()?
        {
            return Ok(started);
        }
        Self::begin()
    }

    fn begin() -> anyhow::Result<Self> {
        let program = this_program().context("could not find the workpot program")?;
        let log_path = paths::service_log_file()?;
        // Before the log exists, which would belong to root then.
        workpot_service::check_owner(log_path.parent().unwrap_or(&log_path))?;
        let (log, output) = ServiceLog::open(&log_path)
            .with_context(|| format!("could not open {}", log_path.display()))?;
        let child = spawn_service(&program, output)
            .with_context(|| format!("could not start {}", program.display()))?;
        Ok(Self {
            child,
            log,
            begun: Instant::now(),
        })
    }

    /// Whether it may still answer. `false` when it gave way to another service, which should
    /// answer by now; an error when it failed.
    fn is_promising(&mut self) -> anyhow::Result<bool> {
        match self.child.try_wait() {
            Ok(None) => Ok(true),
            Ok(Some(status)) if status.success() => Ok(self.begun.elapsed() < ANOTHER_ONE_COMES),
            Ok(Some(status)) => {
                let reason = self.log.failure_reason();
                Err(self
                    .failure(&reason.unwrap_or_else(|| format!("the service ended ({status})"))))
            }
            Err(e) => Err(anyhow!("could not check on the service: {e}")),
        }
    }

    /// Two commands may start a service at the same moment. Wait for the one that is not needed,
    /// so that it cannot take over later, when the user has stopped the other one.
    pub fn settle(mut self, serving_pid: u32, deadline: Instant) {
        if self.child.id() == serving_pid {
            return;
        }
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < deadline {
            thread::sleep(EXIT_POLL_INTERVAL);
        }
    }

    /// The error that tells `reason` and where to find more.
    pub fn failure(&self, reason: &str) -> anyhow::Error {
        anyhow!("{reason}\nservice log: {}", self.log.path.display())
    }
}

fn spawn_service(program: &Path, output: File) -> io::Result<Child> {
    let mut command = Command::new(program);
    command
        .args(["serve", "--autostart"])
        .stdin(Stdio::null())
        .stderr(output.try_clone()?)
        .stdout(output);
    // Set inside git hooks, about one repo; the service works on all of them.
    scrub_git_env(&mut command);
    detach(&mut command)?;
    command.spawn()
}

/// Let the service live on when the terminal or the script of this command ends.
///
/// A session of its own rather than just a process group: `ssh` and others that a service runs
/// would find the terminal of this command and stop forever when they ask something there.
fn detach(command: &mut Command) -> io::Result<()> {
    let inherited = files_of_the_caller()?;
    let prepare = move || {
        for file in &inherited {
            // SAFETY: nothing closes files between the fork and the exec. The one that listed
            // them is closed already, which only fails the call.
            let file = unsafe { BorrowedFd::borrow_raw(*file) };
            // Nothing to do about a failure, and nowhere to report it.
            fcntl_setfd(file, FdFlags::CLOEXEC).ok();
        }
        rustix::process::setsid()?;
        Ok(())
    };
    // SAFETY: it only makes system calls that are safe after a fork, and allocates nothing.
    unsafe { command.pre_exec(prepare) };
    Ok(())
}

/// Open files beside the standard ones. A script may hold a lock with one, as `flock 9` does, and
/// the service would keep that lock for as long as it runs.
fn files_of_the_caller() -> io::Result<Vec<RawFd>> {
    let numbers = fs::read_dir("/dev/fd")?
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .filter(|number| *number > 2)
        .collect();
    Ok(numbers)
}

/// The path that this program was started from. Not resolved, because a Homebrew link leads to
/// the installed version also after an upgrade.
fn this_program() -> io::Result<PathBuf> {
    std::path::absolute(without_deleted_mark(std::env::current_exe()?))
}

/// Linux marks the path of a running program once an upgrade has replaced its file.
fn without_deleted_mark(program: PathBuf) -> PathBuf {
    match program.to_str().and_then(|p| p.strip_suffix(" (deleted)")) {
        Some(replaced) if !program.exists() => PathBuf::from(replaced),
        _ => program,
    }
}

/// What a new service writes to `service.log`.
struct ServiceLog {
    path: PathBuf,
    /// Where its output begins.
    start: u64,
}

impl ServiceLog {
    fn open(path: &Path) -> io::Result<(Self, File)> {
        if let Some(directory) = path.parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        // Emptied rather than replaced: a service that is still stopping may have it open, and
        // whoever appends goes on at the new end.
        if file.metadata()?.len() > MAX_LOG_BYTES {
            file.set_len(0)?;
        }
        let log = Self {
            path: path.to_path_buf(),
            start: file.metadata()?.len(),
        };
        Ok((log, file))
    }

    /// Why the service failed, if it could say so.
    fn failure_reason(&self) -> Option<String> {
        let output = self
            .read()
            .inspect_err(|e| log::warn!("could not read {}: {e}", self.path.display()))
            .ok()?;
        let (_, reason) = output.rsplit_once(&format!("{SERVICE_FAILED}: "))?;
        Some(reason.strip_suffix('\n').unwrap_or(reason).to_string())
    }

    fn read(&self) -> io::Result<String> {
        let mut file = File::open(&self.path)?;
        // Another command may have emptied it meanwhile.
        if self.start <= file.metadata()?.len() {
            file.seek(SeekFrom::Start(self.start))?;
        }
        let mut output = Vec::new();
        file.read_to_end(&mut output)?;
        Ok(String::from_utf8_lossy(&output).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::process::{Pid, Signal, kill_process, test_kill_process};
    use std::io::Write;

    #[test]
    fn service_that_is_not_needed_has_ended_before_the_command_goes_on() {
        let started = |seconds: &str| Autostart {
            child: Command::new("sleep").arg(seconds).spawn().expect("sleep"),
            log: ServiceLog {
                path: PathBuf::new(),
                start: 0,
            },
            begun: Instant::now(),
        };
        let is_running = |pid| test_kill_process(pid).is_ok();
        let deadline = Instant::now() + Duration::from_secs(20);

        let not_needed = started("0.2");
        let pid = Pid::from_child(&not_needed.child);
        not_needed.settle(std::process::id(), deadline);
        assert!(!is_running(pid));

        let serving = started("20");
        let (id, pid) = (serving.child.id(), Pid::from_child(&serving.child));
        serving.settle(id, deadline);
        assert!(is_running(pid));
        kill_process(pid, Signal::KILL).expect("kill");
    }

    fn log_in(directory: &tempfile::TempDir) -> PathBuf {
        directory.path().join("data/service.log")
    }

    #[test]
    fn replaced_program_is_found_at_its_old_path() {
        let directory = tempfile::tempdir().expect("tempdir");
        let program = directory.path().join("workpot");
        let marked = directory.path().join("workpot (deleted)");
        assert_eq!(without_deleted_mark(marked.clone()), program);

        fs::write(&marked, "").expect("write");
        assert_eq!(without_deleted_mark(marked.clone()), marked, "a real name");
        assert_eq!(without_deleted_mark(program.clone()), program);
    }

    #[test]
    fn reason_comes_from_the_new_output_only() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = log_in(&directory);
        let (_, mut earlier) = ServiceLog::open(&path).expect("open");
        writeln!(earlier, "{SERVICE_FAILED}: an old reason").expect("write");

        let (log, mut output) = ServiceLog::open(&path).expect("open");
        assert_eq!(log.failure_reason(), None);
        write!(output, "INFO hello\n{SERVICE_FAILED}: line 1\nline 2\n").expect("write");

        assert_eq!(log.failure_reason().as_deref(), Some("line 1\nline 2"));
    }

    #[test]
    fn large_log_is_emptied_and_others_go_on_writing_at_its_new_end() {
        let directory = tempfile::tempdir().expect("tempdir");
        let path = log_in(&directory);
        let (small, mut earlier) = ServiceLog::open(&path).expect("open");
        earlier.set_len(MAX_LOG_BYTES).expect("grow");
        let (kept, _) = ServiceLog::open(&path).expect("open");
        assert_eq!((small.start, kept.start), (0, MAX_LOG_BYTES));
        earlier.write_all(b"!").expect("write");

        let (fresh, _output) = ServiceLog::open(&path).expect("open");
        assert_eq!(fresh.start, 0);
        earlier.write_all(b"last words").expect("write");

        assert_eq!(fs::read(&path).expect("read"), b"last words");
        // Waits for output after an end that is no longer there.
        assert_eq!(kept.read().expect("read"), "last words");
    }
}
