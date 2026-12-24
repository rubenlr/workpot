//! Runs commands, mostly git, where nobody can answer a question. They fail instead of waiting.

use crate::infra::git::prepare_git_command;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

/// A hook can print the log of a whole test run; its end says what went wrong.
const MAX_PRINTED_BYTES: u64 = 16 * 1024;

pub(crate) struct Finished {
    pub status: ExitStatus,
    /// The end of what the command printed on both outputs, safe to show and to log.
    pub printed: String,
}

/// `git` with no terminal, no editor and no prompt.
pub(crate) fn git() -> Command {
    let mut command = Command::new("git");
    prepare_git_command(&mut command, "git");
    forbid_questions(&mut command);
    command
}

pub(crate) fn git_in(folder: &Path) -> Command {
    let mut command = git();
    command.arg("-C").arg(folder);
    command
}

/// Take away every way to ask the user something, except programs that git is configured to use.
pub(crate) fn forbid_questions(command: &mut Command) {
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env("SSH_ASKPASS_REQUIRE", "never")
        // Of the terminal or the editor that this process was started from.
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env_remove("GPG_TTY")
        .stdin(Stdio::null());
    // SAFETY: `setsid` is a system call that is safe after a fork, and nothing is allocated.
    unsafe {
        // In a session of its own the command has no terminal; `ssh` would open that of this
        // process, whatever its input is.
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
}

/// Run a command that [`forbid_questions`] has prepared.
///
/// Its output goes to a file: a pipe would stay open for as long as a program that a hook has
/// left in the background.
pub(crate) fn run(mut command: Command) -> io::Result<Finished> {
    // Goes on without: a service can outlive the temporary folder of whoever started it.
    let output = tempfile::tempfile()
        .inspect_err(|e| log::warn!("cannot keep what a command prints: {e}"))
        .ok();
    match &output {
        Some(file) => command.stdout(file.try_clone()?).stderr(file.try_clone()?),
        None => command.stdout(Stdio::null()).stderr(Stdio::null()),
    };
    let status = command.status()?;
    let printed = match output {
        Some(mut file) => printable(&read_end(&mut file, MAX_PRINTED_BYTES)?),
        None => String::new(),
    };
    Ok(Finished { status, printed })
}

/// At most `max` bytes. Begins with a whole line, because half a URL could not be recognized as
/// one that holds a password.
fn read_end(file: &mut File, max: u64) -> io::Result<String> {
    let length = file.metadata()?.len();
    let start = length.saturating_sub(max);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.take(max).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    if start == 0 {
        return Ok(text.into_owned());
    }
    let whole_lines = text.split_once('\n').map_or("", |(_, rest)| rest);
    Ok(format!("[...]\n{whole_lines}"))
}

/// Text of a program for the terminal and the log: no escape sequences and no passwords.
pub(crate) fn printable(text: &str) -> String {
    let plain: String = strip_ansi(text)
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect();
    redact_urls(plain.trim())
}

/// Strip ANSI escape sequences from terminal output.
fn strip_ansi(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            skip_ansi_sequence(&mut chars);
            continue;
        }
        result.push(c);
    }
    result
}

fn skip_ansi_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    if chars.next() == Some('[') {
        while let Some(&next) = chars.peek() {
            chars.next();
            if next.is_ascii_alphabetic() || next == '@' || next == '`' {
                break;
            }
        }
    }
}

/// Replace what may be a password or a token in every URL: the user part, and parameters whose
/// name says so. Rather too much than too little.
pub(crate) fn redact_urls(text: &str) -> String {
    const SCHEME_END: &str = "://";
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(SCHEME_END) {
        let (before, after) = rest.split_at(at + SCHEME_END.len());
        redacted.push_str(before);
        let word = after.split(char::is_whitespace).next().unwrap_or(after);
        // Another URL can follow without a space.
        let end = word.find(SCHEME_END).unwrap_or(word.len());
        let (url, others) = after.split_at(end);
        let url = match user_part_end(url) {
            // `ssh://git@host` names an account and no secret.
            Some(end) if before.ends_with("ssh://") && !url[..end].contains(':') => url.to_string(),
            Some(end) => format!("***{}", &url[end..]),
            None => url.to_string(),
        };
        redacted.push_str(&redact_parameters(&url));
        rest = others;
    }
    redacted.push_str(rest);
    redacted
}

/// Where the `@` after the user part is, in a URL without its scheme.
fn user_part_end(url: &str) -> Option<usize> {
    let authority = url.split('/').next().unwrap_or(url);
    // `me:pa/ss@host` is no valid URL, but somebody who forgot to encode the password has it.
    let has_password = authority.contains(':');
    authority
        .rfind('@')
        .or_else(|| url.rfind('@').filter(|_| has_password))
}

fn redact_parameters(url: &str) -> String {
    const SECRETS: [&str; 7] = [
        "token",
        "passw",
        "secret",
        "key",
        "sig",
        "auth",
        "credential",
    ];
    let Some((address, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let redact = |parameter: &str| match parameter.split_once('=') {
        Some((name, _)) if SECRETS.iter().any(|s| name.to_lowercase().contains(s)) => {
            format!("{name}=***")
        }
        _ => parameter.to_string(),
    };
    let query: Vec<String> = query.split('&').map(redact).collect();
    format!("{address}?{}", query.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> Finished {
        let mut command = Command::new("/bin/sh");
        forbid_questions(&mut command);
        command.args(["-c", script]);
        run(command).expect("run")
    }

    #[test]
    fn urls_lose_their_user_part_wherever_they_are() {
        for (text, expected) in [
            (
                "failed to push to 'https://me:s3cret@git.example.com/a.git'",
                "failed to push to 'https://***@git.example.com/a.git'",
            ),
            (
                "https://t0ken@git.example.com",
                "https://***@git.example.com",
            ),
            ("ssh://git@git.example.com/a", "ssh://git@git.example.com/a"),
            (
                "ssh://me:pw@git.example.com/a",
                "ssh://***@git.example.com/a",
            ),
            (
                "https://a:b@c@host/x https://d:e@f",
                "https://***@host/x https://***@f",
            ),
            ("https://a:b?c#d@host/x", "https://***@host/x"),
            ("https://git.example.com/a@b", "https://git.example.com/a@b"),
            (
                "https://git.example.com mail a@b",
                "https://git.example.com mail a@b",
            ),
            (
                "to 'https://me:s3c/r@t@git.example.com/a.git'",
                "to 'https://***@git.example.com/a.git'",
            ),
            (
                "https://git.example.com:8443/a",
                "https://git.example.com:8443/a",
            ),
            (
                "https://h/a?private_token=s3cret&b=1&API_KEY=x&passwd=y c",
                "https://h/a?private_token=***&b=1&API_KEY=***&passwd=*** c",
            ),
            ("https://a:b@c,https://d:e@f", "https://***@c,https://***@f"),
            ("https://h/new?branch=main", "https://h/new?branch=main"),
            ("no url, a@b", "no url, a@b"),
            ("ends with https://", "ends with https://"),
        ] {
            assert_eq!(redact_urls(text), expected);
        }
    }

    #[test]
    fn git_does_not_ask() {
        let git = git();
        let value = |name: &str| git.get_envs().find(|(key, _)| *key == name).map(|(_, v)| v);
        assert_eq!(value("GIT_TERMINAL_PROMPT"), Some(Some("0".as_ref())));
        assert_eq!(value("SSH_ASKPASS_REQUIRE"), Some(Some("never".as_ref())));
        assert_eq!(value("GIT_ASKPASS"), Some(None), "taken away");
    }

    #[test]
    fn printed_text_has_no_control_characters() {
        assert_eq!(
            printable("\x1b[31mred\x1b[m\r\n5%\r10%\x07\n\tend\n"),
            "red\n\n5%\n10%\n\tend"
        );
        // A color inside must not hide the URL.
        assert_eq!(printable("https:\x1b[1m//a:b@host"), "https://***@host");
    }

    #[test]
    fn both_outputs_are_kept_in_order_with_the_status() {
        let finished = sh("echo one; echo two >&2; echo three; exit 3");
        assert_eq!(finished.printed, "one\ntwo\nthree");
        assert_eq!(finished.status.code(), Some(3));
    }

    #[test]
    fn only_whole_lines_of_the_end_of_a_long_output_are_kept() {
        let mut file = tempfile::tempfile().expect("tempfile");
        file.write_all(b"https://me:s3cret@host\nlast\n")
            .expect("write");

        for max in 6..28 {
            assert_eq!(read_end(&mut file, max).expect("read"), "[...]\nlast\n");
        }
        assert_eq!(read_end(&mut file, 3).expect("read"), "[...]\n");
        assert!(read_end(&mut file, 100).expect("read").starts_with("https"));
    }

    #[test]
    fn command_has_no_terminal_and_no_input() {
        let finished = sh("(: </dev/tty) 2>/dev/null && echo terminal; read -r line || echo none");
        assert_eq!(finished.printed, "none");
        // Also where the tests themselves run without a terminal.
        let ids = sh("echo $$; ps -o pgid= -p $$").printed;
        let ids: Vec<&str> = ids.split_whitespace().collect();
        assert_eq!(ids[0], ids[1], "not in a session of its own");
    }

    #[test]
    fn what_a_command_leaves_in_the_background_is_not_waited_for() {
        let start = Instant::now();
        let finished = sh("sleep 20 & echo $!");
        assert!(start.elapsed() < Duration::from_secs(10));
        let killed = Command::new("kill").arg(&finished.printed).status();
        assert!(killed.expect("kill").success());
    }
}
