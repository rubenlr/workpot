//! Shows notifications on the desktop of the user, with the program that the system has for that.

use crate::infra::remote_provider::{Wanted, resolve_cli};
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use thiserror::Error;
use workpot_git::unattended::{self, Patience, printable_line};

/// The programs hand the text to the system and end within a second.
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// Enough of what a program prints to know why it failed.
const MAX_REASON_CHARS: usize = 300;

/// Plain text. It can hold what other people have written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: String,
    /// Web page to open on a click. Not every program can do that.
    pub url: Option<String>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Program {
    /// The only one here that can open a link. The user may have installed it.
    TerminalNotifier,
    /// Always there. A click on what it shows opens Script Editor.
    Osascript,
    NotifySend,
}

impl Program {
    fn name(self) -> &'static str {
        match self {
            Self::TerminalNotifier => "terminal-notifier",
            Self::Osascript => "osascript",
            Self::NotifySend => "notify-send",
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
        let Notification { title, body, .. } = notification;
        let (constant, body) = match self {
            Self::TerminalNotifier => return terminal_notifier_arguments(notification),
            Self::Osascript => (&SCRIPT[..], body.clone()),
            Self::NotifySend => (&["--app-name=Workpot"][..], escape_body(body)),
        };
        let constant = constant.iter().map(ToString::to_string);
        constant
            .chain(["--".to_string(), title.clone(), body])
            .collect()
    }
}

/// `terminal-notifier` reads a value that starts with a bracket or a quote as a property list, and
/// one that starts with `-` as an option. It takes one backslash off the start of any value.
fn terminal_notifier_arguments(notification: &Notification) -> Vec<String> {
    let Notification { title, body, url } = notification;
    let url = url.as_deref().filter(|url| {
        let is_safe = is_web_page(url);
        if !is_safe {
            log::warn!("a notification is shown without its link, which is no web page");
        }
        is_safe
    });
    [
        ("-title", Some(title.as_str())),
        ("-message", Some(body)),
        ("-open", url),
    ]
    .into_iter()
    .filter_map(|(option, value)| Some([option.to_string(), format!("\\{}", value?)]))
    .flatten()
    .collect()
}

/// A host supplies the link, and a click would also open a file or an app.
fn is_web_page(url: &str) -> bool {
    let has_scheme = ["https://", "http://"].iter().any(|s| url.starts_with(s));
    has_scheme && !url.contains(|c: char| c.is_whitespace() || c.is_control())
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

    /// Looks each time, so that a program that the user installs is used without a restart.
    fn program(&self) -> (Program, PathBuf) {
        let find = |program: Program| match &self.folder {
            Some(folder) => folder.join(program.name()),
            None => PathBuf::from(resolve_cli(program.name())),
        };
        match self.desktop {
            Desktop::Linux => (Program::NotifySend, find(Program::NotifySend)),
            Desktop::MacOs => {
                let with_links = find(Program::TerminalNotifier);
                if with_links.is_file() {
                    return (Program::TerminalNotifier, with_links);
                }
                let path = match &self.folder {
                    Some(_) => find(Program::Osascript),
                    None => PathBuf::from("/usr/bin/osascript"),
                };
                (Program::Osascript, path)
            }
        }
    }
}

impl Notifier for DesktopNotifier {
    fn show(&self, notification: &Notification, wanted: Wanted<'_>) -> Result<(), NotifierError> {
        let (program, path) = self.program();
        log::debug!("showing a notification with {}", path.display());
        let mut command = Command::new(path);
        unattended::forbid_questions(&mut command);
        command.args(program.arguments(notification));
        let program = program.name();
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

    const ALL: [Program; 3] = [
        Program::TerminalNotifier,
        Program::Osascript,
        Program::NotifySend,
    ];

    fn desktop(program: Program) -> Desktop {
        match program {
            Program::TerminalNotifier | Program::Osascript => Desktop::MacOs,
            Program::NotifySend => Desktop::Linux,
        }
    }

    /// A notifier whose program is this shell script.
    fn notifier(program: Program, folder: &Path, script: &str) -> DesktopNotifier {
        let path = folder.join(program.name());
        // Not written by this process: a test that forks meanwhile would keep it busy.
        let source = folder.join("source");
        fs::write(&source, format!("#!/bin/sh\n{script}\n")).expect("script");
        fs::set_permissions(&source, fs::Permissions::from_mode(0o755)).expect("chmod");
        let copied = Command::new("cp").arg("-p").args([source, path]).status();
        assert!(copied.expect("cp").success());
        DesktopNotifier {
            desktop: desktop(program),
            folder: Some(folder.to_path_buf()),
        }
    }

    fn notification(title: &str, body: &str) -> Notification {
        Notification {
            title: title.into(),
            body: body.into(),
            url: None,
        }
    }

    /// All that the program gets.
    fn arguments(program: Program, shown: &Notification) -> Vec<String> {
        let folder = tempfile::tempdir().expect("tempdir");
        let file = folder.path().join("arguments");
        let script = format!("printf '%s\\0' \"$@\" > '{}'", file.display());
        let notifier = notifier(program, folder.path(), &script);
        assert_eq!(notifier.show(shown, &|| true), Ok(()));
        let text = fs::read_to_string(file).expect("arguments");
        text.split_terminator('\0').map(String::from).collect()
    }

    /// What the program gets after the part that is always the same.
    fn received(program: Program, shown: &Notification) -> Vec<String> {
        let arguments = arguments(program, shown);
        let constant: &[&str] = match program {
            Program::TerminalNotifier => &[],
            Program::Osascript => &[
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                "--",
            ],
            Program::NotifySend => &["--app-name=Workpot", "--"],
        };
        let (before, after) = arguments.split_at(constant.len());
        assert_eq!(before, constant);
        after.to_vec()
    }

    #[test]
    fn hostile_text_reaches_the_program_as_plain_arguments() {
        let hostile = "-e \"quit\" 'x' $(id) `id`\n--hint=a \\ \\074b\\076 <b>&amp;</b> é";
        let shown = notification(hostile, hostile);

        assert_eq!(received(Program::Osascript, &shown), [hostile, hostile]);
        let escaped = "-e \"quit\" 'x' $(id) `id`\n--hint=a \\\\ \\\\074b\\\\076 \
                       &lt;b&gt;&amp;amp;&lt;/b&gt; é";
        assert_eq!(received(Program::NotifySend, &shown), [hostile, escaped]);
    }

    #[test]
    fn terminal_notifier_gets_every_value_behind_one_backslash() {
        for text in [
            "[a] (b)",
            "-open",
            "\"q\" $(id) `id`",
            "\\074\n{x}",
            "plain",
        ] {
            let shown = Notification {
                url: Some("https://git.example.com/acme/api/-/merge_requests/1".into()),
                ..notification(text, text)
            };
            let escaped = format!("\\{text}");
            let expected = [
                "-title",
                &escaped,
                "-message",
                &escaped,
                "-open",
                "\\https://git.example.com/acme/api/-/merge_requests/1",
            ];
            assert_eq!(received(Program::TerminalNotifier, &shown), expected);
        }
    }

    #[test]
    fn link_that_is_no_web_page_is_left_out() {
        for url in [
            "file:///Applications/Calculator.app",
            "javascript:alert(1)",
            "ssh://git.example.com",
            "/acme/api",
            "https://git.example.com/a b",
            "https://git.example.com/a\nb",
            "",
        ] {
            let shown = Notification {
                url: Some(url.into()),
                ..notification("a", "b")
            };
            let expected = ["-title", "\\a", "-message", "\\b"];
            assert_eq!(
                received(Program::TerminalNotifier, &shown),
                expected,
                "{url:?}"
            );
        }
    }

    #[test]
    fn program_that_can_open_links_is_used_as_soon_as_it_is_there() {
        let folder = tempfile::tempdir().expect("tempdir");
        let desktop = notifier(Program::Osascript, folder.path(), "exit 0");
        assert_eq!(desktop.program().0, Program::Osascript);
        notifier(Program::TerminalNotifier, folder.path(), "exit 0");
        assert_eq!(desktop.program().0, Program::TerminalNotifier);
    }

    #[test]
    fn program_that_is_missing_or_fails_is_an_error_that_says_why() {
        for program in ALL {
            let folder = tempfile::tempdir().expect("tempdir");
            let shown = notification("a", "b");
            let show = |notifier: DesktopNotifier| {
                let shown = notifier.show(&shown, &|| true);
                shown.expect_err("not shown").to_string()
            };
            let missing = DesktopNotifier {
                desktop: desktop(program),
                folder: Some(folder.path().to_path_buf()),
            };
            let always_there = match desktop(program) {
                Desktop::MacOs => "osascript",
                Desktop::Linux => "notify-send",
            };
            assert_eq!(show(missing), format!("`{always_there}` was not found"));

            let script = "printf 'no \\033[31mbus\\nhere' >&2; exit 1";
            let failing = notifier(program, folder.path(), script);
            let name = program.name();
            assert_eq!(show(failing), format!("`{name}` failed: no bus here"));
            let silent = show(notifier(program, folder.path(), "exit 3"));
            assert!(silent.contains("exit status: 3"), "{silent}");
        }
    }

    #[test]
    fn program_that_hangs_is_ended_when_nobody_wants_it_any_more() {
        let folder = tempfile::tempdir().expect("tempdir");
        let hanging = notifier(Program::Osascript, folder.path(), "sleep 60");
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
