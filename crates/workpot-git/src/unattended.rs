//! Runs commands, mostly git, where nobody can answer a question. They fail instead of waiting.
//! [`run_interactive`] is the other way, for a user at the terminal.

use rustix::process::{Pid, Signal, kill_process_group};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// A hook can print the log of a whole test run; its end says what went wrong.
const MAX_PRINTED_BYTES: u64 = 16 * 1024;

/// Pauses between two looks at a running command. They grow, so that waiting costs nothing.
const FIRST_PAUSE: Duration = Duration::from_millis(2);
const LONGEST_PAUSE: Duration = Duration::from_millis(100);

/// For a command that is told to stop. Git needs it to remove its locks and a half-made clone.
const TIME_TO_CLEAN_UP: Duration = Duration::from_secs(2);

/// How long to wait for a command that could hang, such as one that uses the network.
#[derive(Clone, Copy)]
pub struct Patience<'a> {
    pub limit: Duration,
    /// Asked again and again while the command runs.
    pub wanted: &'a dyn Fn() -> bool,
}

pub struct Finished {
    pub status: ExitStatus,
    /// The end of what the command printed on both outputs, safe to show and to log.
    pub printed: String,
}

/// Clear hook-injected `GIT_*` so a subprocess uses its `-C`/cwd repo, not the parent checkout.
///
/// A git hook sets `GIT_DIR` / `GIT_WORK_TREE` on the test process; without scrubbing,
/// `git -C {path} fetch` can succeed against the wrong repo and leave remotes empty.
pub fn scrub_git_env(cmd: &mut Command) {
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
    ] {
        cmd.env_remove(key);
    }
}

fn program_is_git(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name == "git" || name.eq_ignore_ascii_case("git.exe"))
}

/// Scrub hook `GIT_*` and, for `git`, allow bare repos under `safe.bareRepository=explicit`.
///
/// Newer git may set `safe.bareRepository=explicit`, which rejects even `git -C <bare> …`
/// unless `--git-dir` is used. Callers can target bare repos; `-c safe.bareRepository=all` keeps git
/// working in them. Git takes no lock that it can do without.
pub fn prepare_git_command(cmd: &mut Command, program: &str) {
    scrub_git_env(cmd);
    if program_is_git(program) {
        cmd.args(["-c", "safe.bareRepository=all"]);
        // `git status` would otherwise lock the index to refresh it, and make a commit that the
        // user runs at the same time fail.
        cmd.env("GIT_OPTIONAL_LOCKS", "0");
    }
}

/// `git` with no terminal, no editor and no prompt.
pub fn git() -> Command {
    let mut command = Command::new("git");
    prepare_git_command(&mut command, "git");
    forbid_questions(&mut command);
    command
}

pub fn git_in(folder: &Path) -> Command {
    let mut command = git();
    command.arg("-C").arg(folder);
    command
}

/// Take away every way to ask the user something, except programs that git is configured to use.
pub fn forbid_questions(command: &mut Command) {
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

/// For git commands that no user waits for: a credential manager must not open a window.
pub fn expect_nobody(command: &mut Command) {
    command.env("GCM_INTERACTIVE", "never");
}

/// `ssh` must not try empty passwords, which a host can take for an attack.
///
/// Leaves it alone when the user has a command of their own for it: that one would be replaced.
/// It has no terminal to ask on either. `repo` is `None` for one that is still to be cloned.
pub fn use_ssh_batch_mode(command: &mut Command, repo: Option<&Path>) {
    if !has_own_ssh_command(repo) {
        command.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
}

fn has_own_ssh_command(repo: Option<&Path>) -> bool {
    let is_set = |name: &str| std::env::var_os(name).is_some();
    if is_set("GIT_SSH_COMMAND") || is_set("GIT_SSH") {
        return true;
    }
    let mut git = match repo {
        Some(folder) => git_in(folder),
        None => git_in(Path::new("/")),
    };
    git.args(["config", "--get-regexp"]).arg(match repo {
        Some(_) => r"^core\.sshcommand$",
        // An included file can hold for the folder of the clone only.
        None => r"^(core\.sshcommand|includeif\..*)$",
    });
    git.stdout(Stdio::null()).stderr(Stdio::null());
    match git.status() {
        // Finds nothing.
        Ok(status) => status.code() != Some(1),
        Err(e) => {
            log::warn!("cannot read the configuration of git: {e}");
            true
        }
    }
}

/// Run a command that [`forbid_questions`] has prepared, for as long as it takes.
pub fn run(command: Command) -> io::Result<Finished> {
    run_and_wait(command, Child::wait)
}

/// Run a command for a user who waits at the terminal. It keeps the terminal, the input and the
/// process group of this process, so that it can ask for a passphrase and Ctrl-C reaches it.
///
/// Do not pass a command that [`forbid_questions`] has prepared, and there is no time limit: the
/// way that the others are stopped only works for a command that leads a session.
pub fn run_interactive(mut command: Command) -> io::Result<ExitStatus> {
    command.status()
}

/// As [`run`], but ends the command when the patience does. That is an error.
pub fn run_within(command: Command, patience: Patience<'_>) -> io::Result<Finished> {
    run_and_wait(command, |child| wait_within(child, patience))
}

/// Its output goes to a file: a pipe would stay open for as long as a program that a hook has
/// left in the background.
fn run_and_wait(
    mut command: Command,
    wait: impl FnOnce(&mut Child) -> io::Result<ExitStatus>,
) -> io::Result<Finished> {
    // Goes on without: a service can outlive the temporary folder of whoever started it.
    let output = tempfile::tempfile()
        .inspect_err(|e| log::warn!("cannot keep what a command prints: {e}"))
        .ok();
    match &output {
        Some(file) => command.stdout(file.try_clone()?).stderr(file.try_clone()?),
        None => command.stdout(Stdio::null()).stderr(Stdio::null()),
    };
    let status = wait(&mut command.spawn()?)?;
    let printed = match output {
        Some(mut file) => printable(&read_end(&mut file, MAX_PRINTED_BYTES)?),
        None => String::new(),
    };
    Ok(Finished { status, printed })
}

/// Run a command that [`forbid_questions`] has prepared, and return all of its output.
pub fn output_within(mut command: Command, patience: Patience<'_>) -> io::Result<Output> {
    // Files, because nobody would read from pipes while this waits.
    let (mut stdout, mut stderr) = (tempfile::tempfile()?, tempfile::tempfile()?);
    command
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let status = wait_within(&mut command.spawn()?, patience)?;
    Ok(Output {
        status,
        stdout: read_all(&mut stdout)?,
        stderr: read_all(&mut stderr)?,
    })
}

pub(crate) fn read_all(file: &mut File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn wait_within(child: &mut Child, patience: Patience<'_>) -> io::Result<ExitStatus> {
    let started = Instant::now();
    let mut pause = FIRST_PAUSE;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let reason = if started.elapsed() >= patience.limit {
            let limit = patience.limit.as_secs();
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("gave up after {limit} seconds"),
            )
        } else if !(patience.wanted)() {
            io::Error::other("stopped, because something else had to run")
        } else {
            thread::sleep(pause);
            pause = (pause * 2).min(LONGEST_PAUSE);
            continue;
        };
        stop(child);
        return Err(reason);
    }
}

/// End a command and all that it has started. It leads a session, see [`forbid_questions`].
fn stop(child: &mut Child) {
    signal_group(child, Signal::TERM);
    let deadline = Instant::now() + TIME_TO_CLEAN_UP;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(None) => thread::sleep(FIRST_PAUSE),
            Ok(Some(_)) => return,
            Err(e) => {
                log::warn!("cannot wait for a command that was stopped: {e}");
                return;
            }
        }
    }
    signal_group(child, Signal::KILL);
    if let Err(e) = child.wait() {
        log::warn!("cannot wait for a command that was killed: {e}");
    }
}

fn signal_group(child: &Child, signal: Signal) {
    if let Err(e) = kill_process_group(Pid::from_child(child), signal) {
        log::warn!("cannot stop a command: {e}");
    }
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

/// Text of a program or of other people for the terminal and the log: no escape sequences, nothing
/// that changes the order in which characters are shown, and no passwords.
pub fn printable(text: &str) -> String {
    let plain: String = strip_ansi(text)
        .chars()
        .map(|c| if c == '\r' { '\n' } else { c })
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .filter(|c| !is_invisible(*c))
        .collect();
    redact_urls(plain.trim())
}

/// [`printable`] text without line breaks, tabs and gaps, for a cell of a table.
pub fn printable_line(text: &str) -> String {
    let words: Vec<String> = printable(text)
        .split_whitespace()
        .map(str::to_string)
        .collect();
    words.join(" ")
}

/// A branch or ref name for the terminal. Unlike [`printable_line`], which drops what would
/// mislead, this writes each such character as `\u{202e}`: two names never look alike, and what is
/// shown never names another branch. Git allows no `\` in a name.
#[must_use]
pub fn shown_name(name: &str) -> String {
    let mut shown = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_control() || c.is_whitespace() || is_invisible(c) {
            shown.extend(c.escape_unicode());
        } else {
            shown.push(c);
        }
    }
    shown
}

/// Invisible characters that let a text look like another one, see Unicode TR36: those that
/// change the order, and those that take no room. Right-to-left scripts and emoji work without
/// them; the joiners `U+200C` and `U+200D`, which both need, stay.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{180E}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
    )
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

    fn sh_within(script: &str, patience: Patience<'_>) -> io::Result<Finished> {
        let mut command = Command::new("/bin/sh");
        forbid_questions(&mut command);
        command.args(["-c", script]);
        run_within(command, patience)
    }

    /// Whether a process with this number still runs.
    fn is_running(pid: &str) -> bool {
        let kill = Command::new("kill").args(["-0", pid]).output();
        kill.expect("kill").status.success()
    }

    #[test]
    fn command_that_hangs_is_ended_with_all_that_it_has_started() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pid_file = dir.path().join("pid");
        // The shell cleans up, as git does with its locks. It must not reach the end of the script:
        // bash 3.2, the `sh` of macOS, can then drop a signal that still waits for its trap.
        let script = format!(
            "trap 'touch {0}/clean; exit 1' TERM; sleep 60 & echo $! > {0}/new; mv {0}/new {0}/pid; while :; do wait; sleep 0.1; done",
            dir.path().display()
        );
        let started = Instant::now();

        let stopped = sh_within(
            &script,
            Patience {
                limit: Duration::from_secs(60),
                wanted: &|| !pid_file.exists(),
            },
        );

        let error = stopped.err().expect("an error").to_string();
        assert!(error.contains("something else had to run"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(30));
        assert!(dir.path().join("clean").exists());
        let pid = std::fs::read_to_string(&pid_file).expect("pid");
        let deadline = Instant::now() + Duration::from_secs(20);
        while is_running(pid.trim()) {
            assert!(Instant::now() < deadline, "still running");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn command_that_does_not_listen_is_killed_after_the_limit() {
        let limited = sh_within(
            "trap '' TERM; while :; do sleep 0.1; done",
            Patience {
                limit: Duration::from_millis(50),
                wanted: &|| true,
            },
        );

        let error = limited.err().expect("an error");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn both_outputs_come_apart_and_whole() {
        let mut command = Command::new("/bin/sh");
        forbid_questions(&mut command);
        // More than fits into a pipe.
        command.args(["-c", "yes | head -c 300000; echo oops >&2; exit 4"]);
        let output = output_within(
            command,
            Patience {
                limit: Duration::from_secs(60),
                wanted: &|| true,
            },
        )
        .expect("output");
        assert_eq!(output.stdout.len(), 300_000);
        assert_eq!(output.stderr, b"oops\n");
        assert_eq!(output.status.code(), Some(4));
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
    fn only_git_gets_its_settings_and_every_program_loses_the_repo_of_a_hook() {
        for (program, is_git) in [("git", true), ("/usr/bin/git", true), ("gh", false)] {
            let mut command = Command::new(program);
            prepare_git_command(&mut command, program);
            let value = |name: &str| {
                let mut envs = command.get_envs();
                envs.find(|(key, _)| *key == name).map(|(_, v)| v)
            };
            for name in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY",
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                "GIT_COMMON_DIR",
            ] {
                assert_eq!(value(name), Some(None), "{program}: {name}");
            }
            let args: Vec<_> = command.get_args().collect();
            if is_git {
                assert_eq!(args, ["-c", "safe.bareRepository=all"], "{program}");
                assert_eq!(value("GIT_OPTIONAL_LOCKS"), Some(Some("0".as_ref())));
            } else {
                assert!(args.is_empty(), "{program}: {args:?}");
                assert_eq!(value("GIT_OPTIONAL_LOCKS"), None, "{program}");
            }
        }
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
    fn command_for_a_user_stays_in_the_process_group() {
        let mut command = Command::new("/bin/sh");
        // Fails when the shell leads a group of its own.
        command.args(["-c", "test $(ps -o pgid= -p $$) != $$"]);
        assert!(run_interactive(command).expect("run").success());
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

    #[test]
    fn printable_text_cannot_fool_the_reader() {
        let hostile =
            "\u{1b}[2Ja\u{202e}b\u{2066}c\u{200f}\u{7}\r\n  https://me:pw@host/x\t\u{1b}]0;t\u{7}d";
        assert_eq!(printable_line(hostile), "abc https://***@host/x 0;td");
        assert_eq!(printable("one\r\ntwo\tthree").matches('\n').count(), 2);
        assert_eq!(
            printable_line("fe\u{200b}a\u{2060}t\u{feff}\u{e0041}"),
            "feat"
        );
        assert_eq!(shown_name("feat/x"), "feat/x");
        assert_eq!(
            shown_name("fe\u{200b}at\u{a0}\u{202e}"),
            "fe\\u{200b}at\\u{a0}\\u{202e}"
        );
        // Names and titles in other scripts stay as they are.
        for text in ["Lisa vahemälu", "إضافة ذاكرة", "キャッシュ 🎉"] {
            assert_eq!(printable_line(text), text);
        }
    }
}
