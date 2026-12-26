//! Shows notifications on the desktop of the user, with the program that the system has for that.

use crate::infra::remote_provider::{Wanted, resolve_cli};
use crate::infra::unattended::{self, Patience, printable_line};
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use thiserror::Error;

/// Both programs hand the text to the system and end within a second.
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// Enough of what a program prints to know why it failed.
const MAX_REASON_CHARS: usize = 300;

/// Plain text. It can hold what other people have written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
}

/// Safe to log and to show.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NotifierError {
    #[error("`{0}` was not found")]
    Missing(&'static str),
    /// The user may have seen the notification nevertheless.
    #[error("`{0}` did not end in time")]
    TimedOut(&'static str),
    #[error("`{program}` failed: {reason}")]
    Failed {
        program: &'static str,
        reason: String,
    },
}

/// Process boundary, so that tests show nothing on a real desktop.
pub trait Notifier: Send + Sync {
    /// Success means that the system has taken it. Whether it shows it is up to its settings.
    fn show(&self, notification: &Notification, wanted: Wanted<'_>) -> Result<(), NotifierError>;
}

#[derive(Debug, Clone, Copy)]
enum Desktop {
    MacOs,
    /// Any that has the notifications of freedesktop.org.
    Linux,
}

impl Desktop {
    fn program(self) -> &'static str {
        match self {
            Self::MacOs => "osascript",
            Self::Linux => "notify-send",
        }
    }

    fn find_program(self) -> PathBuf {
        match self {
            Self::MacOs => PathBuf::from("/usr/bin/osascript"),
            Self::Linux => PathBuf::from(resolve_cli(self.program())),
        }
    }

    /// No text of the notification is ever a part of a script or can be taken for an option.
    fn arguments(self, notification: &Notification) -> Vec<String> {
        const SCRIPT: [&str; 6] = [
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv)",
            "-e",
            "end run",
        ];
        let Notification { title, body } = notification;
        let (constant, body) = match self {
            Self::MacOs => (&SCRIPT[..], body.clone()),
            Self::Linux => (&["--app-name=Workpot"][..], escape_body(body)),
        };
        let constant = constant.iter().map(ToString::to_string);
        constant
            .chain(["--".to_string(), title.clone(), body])
            .collect()
    }
}

/// `notify-send` turns escape sequences such as `\n` and `\074` of the body into characters, and
/// the desktop then reads markup in it. The title is taken as it is.
fn escape_body(body: &str) -> String {
    body.replace('\\', r"\\")
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub struct DesktopNotifier {
    desktop: Desktop,
    /// Look for the program here and nowhere else.
    folder: Option<PathBuf>,
}

impl DesktopNotifier {
    /// With `WORKPOT_CLI_DIR`, uses only a program in that folder, as for `gh` and `glab`. So a test
    /// that keeps away from the real ones cannot reach the real desktop either.
    pub fn of_this_system() -> Self {
        Self {
            desktop: if cfg!(target_os = "macos") {
                Desktop::MacOs
            } else {
                Desktop::Linux
            },
            folder: std::env::var_os("WORKPOT_CLI_DIR").map(PathBuf::from),
        }
    }
}

impl Notifier for DesktopNotifier {
    fn show(&self, notification: &Notification, wanted: Wanted<'_>) -> Result<(), NotifierError> {
        let program = self.desktop.program();
        let path = match &self.folder {
            Some(folder) => folder.join(program),
            None => self.desktop.find_program(),
        };
        let mut command = Command::new(path);
        unattended::forbid_questions(&mut command);
        command.args(self.desktop.arguments(notification));
        let patience = Patience {
            limit: TIME_LIMIT,
            wanted,
        };
        let failed = |reason: String| NotifierError::Failed { program, reason };
        let finished = unattended::run_within(command, patience).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => NotifierError::Missing(program),
            io::ErrorKind::TimedOut => NotifierError::TimedOut(program),
            _ => failed(e.to_string()),
        })?;
        if finished.status.success() {
            return Ok(());
        }
        let printed = printable_line(&finished.printed);
        Err(failed(if printed.is_empty() {
            finished.status.to_string()
        } else {
            printed.chars().take(MAX_REASON_CHARS).collect()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    const BOTH: [Desktop; 2] = [Desktop::MacOs, Desktop::Linux];

    /// A notifier whose program is this shell script.
    fn notifier(desktop: Desktop, folder: &Path, script: &str) -> DesktopNotifier {
        let program = folder.join(desktop.program());
        // Not written by this process: a test that forks meanwhile would keep it busy.
        let source = folder.join("source");
        fs::write(&source, format!("#!/bin/sh\n{script}\n")).expect("script");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).expect("chmod");
        let copied = Command::new("cp")
            .arg("-p")
            .args([source, program])
            .status();
        assert!(copied.expect("cp").success());
        DesktopNotifier {
            desktop,
            folder: Some(folder.to_path_buf()),
        }
    }

    fn notification(title: &str, body: &str) -> Notification {
        Notification {
            title: title.into(),
            body: body.into(),
        }
    }

    /// What the program gets after the part that is always the same.
    fn received(desktop: Desktop, shown: &Notification) -> Vec<String> {
        let folder = tempfile::tempdir().expect("tempdir");
        let file = folder.path().join("arguments");
        let script = format!("printf '%s\\0' \"$@\" > '{}'", file.display());
        let notifier = notifier(desktop, folder.path(), &script);
        assert_eq!(notifier.show(shown, &|| true), Ok(()));
        let text = fs::read_to_string(file).expect("arguments");
        let arguments: Vec<_> = text.split_terminator('\0').map(String::from).collect();
        let constant: &[&str] = match desktop {
            Desktop::MacOs => &[
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--",
            ],
            Desktop::Linux => &["--app-name=Workpot", "--"],
        };
        let (before, after) = arguments.split_at(constant.len());
        assert_eq!(before, constant);
        after.to_vec()
    }

    #[test]
    fn hostile_text_reaches_the_program_as_plain_arguments() {
        let hostile = "-e \"quit\" 'x' $(id) `id`\n--hint=a \\ \\074b\\076 <b>&amp;</b> é";
        let shown = notification(hostile, hostile);

        assert_eq!(received(Desktop::MacOs, &shown), [hostile, hostile]);
        let escaped = "-e \"quit\" 'x' $(id) `id`\n--hint=a \\\\ \\\\074b\\\\076 \
                       &lt;b&gt;&amp;amp;&lt;/b&gt; é";
        assert_eq!(received(Desktop::Linux, &shown), [hostile, escaped]);
    }

    #[test]
    fn program_that_is_missing_or_fails_is_an_error_that_says_why() {
        for desktop in BOTH {
            let folder = tempfile::tempdir().expect("tempdir");
            let shown = notification("a", "b");
            let show = |notifier: DesktopNotifier| {
                let shown = notifier.show(&shown, &|| true);
                shown.expect_err("not shown").to_string()
            };
            let program = desktop.program();
            let missing = DesktopNotifier {
                desktop,
                folder: Some(folder.path().to_path_buf()),
            };
            assert_eq!(show(missing), format!("`{program}` was not found"));

            let script = "printf 'no \\033[31mbus\\nhere' >&2; exit 1";
            let failing = notifier(desktop, folder.path(), script);
            assert_eq!(show(failing), format!("`{program}` failed: no bus here"));
            let silent = show(notifier(desktop, folder.path(), "exit 3"));
            assert!(silent.contains("exit status: 3"), "{silent}");
        }
    }

    #[test]
    fn program_that_hangs_is_ended_when_nobody_wants_it_any_more() {
        let folder = tempfile::tempdir().expect("tempdir");
        let hanging = notifier(Desktop::MacOs, folder.path(), "sleep 60");
        let asked = std::cell::Cell::new(0);
        let wanted = || {
            asked.set(asked.get() + 1);
            asked.get() < 3
        };

        let shown = hanging.show(&notification("a", "b"), &wanted);

        assert!(
            matches!(&shown, Err(NotifierError::Failed { .. })),
            "{shown:?}"
        );
    }
}
