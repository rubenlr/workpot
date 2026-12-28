//! The command that brings a deleted branch back. It is pasted into a shell, and a name of a
//! branch is written by other people, so no character of it may mean something to the shell.

use crate::Oid;
use crate::refs::HEADS;
use crate::unattended::{printable, redact_urls, shown_name};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// One `git config` entry of a branch: the full key and its value.
pub(crate) type Setting = (String, OsString);

/// A branch that was deleted: what it takes to have it again.
pub(crate) struct Lost<'a> {
    pub(crate) name: &'a str,
    /// The commit that it was at.
    pub(crate) tip: Oid,
    pub(crate) settings: &'a [Setting],
}

/// The settings as writes of `git config`: how, key and value. The first value of a key replaces
/// what may be left, the others are added to it.
pub(crate) fn writes<'a>(
    settings: impl IntoIterator<Item = &'a Setting>,
) -> impl Iterator<Item = (&'static str, &'a str, &'a OsStr)> {
    let mut seen = HashSet::new();
    settings.into_iter().map(move |(key, value)| {
        let how = if seen.insert(key) {
            "--replace-all"
        } else {
            "--add"
        };
        (how, key.as_str(), value.as_os_str())
    })
}

/// A POSIX shell command that sets these keys in the config of the repository to these values,
/// whatever they held. A key can be given several times.
pub(crate) fn config_command(git_dir: &Path, settings: &[Setting]) -> String {
    let git = git(git_dir);
    let steps: Vec<String> = writes(settings)
        .map(|(how, key, value)| set(&git, how, key, value))
        .collect();
    steps.join(" && ")
}

/// A POSIX shell command that adds this value to the key, after those that it has. Where the key
/// has none, it does nothing and fails: the value alone would not be the whole list.
pub(crate) fn add_command(git_dir: &Path, (key, value): &Setting) -> String {
    let git = git(git_dir);
    let has_one = format!("{git} config --get {} >/dev/null", word(OsStr::new(key)));
    format!("{has_one} && {}", set(&git, "--add", key, value))
}

fn git(git_dir: &Path) -> String {
    format!("git --git-dir={}", word(git_dir.as_os_str()))
}

/// A POSIX shell command that creates the branch again, with its settings. It does nothing when a
/// branch of that name exists. The second value is the keys that are left out, because their value
/// holds what may be a password.
pub(crate) fn command<'a>(git_dir: &Path, lost: &Lost<'a>) -> (String, Vec<&'a str>) {
    let git = git(git_dir);
    let (secret, shown): (Vec<_>, Vec<_>) = lost
        .settings
        .iter()
        .partition(|(_, value)| holds_password(value));
    let mut steps = vec![create(&git, lost.name, lost.tip)];
    steps.extend(writes(shown).map(|(how, key, value)| set(&git, how, key, value)));
    let omitted = secret.into_iter().map(|(key, _)| key.as_str()).collect();
    (steps.join(" && "), omitted)
}

fn create(git: &str, name: &str, tip: Oid) -> String {
    // `git branch` refuses a name that starts with `-`, although git can have such a branch.
    if name.starts_with('-') {
        let refname = word(OsStr::new(&format!("{HEADS}{name}")));
        return format!("{git} update-ref {refname} {tip} ''");
    }
    format!("{git} branch {} {tip}", word(OsStr::new(name)))
}

fn set(git: &str, how: &str, key: &str, value: &OsStr) -> String {
    let key = word(OsStr::new(key));
    // `$(...)` drops the line breaks at the end of a word of `printf`, so an `x` is put after
    // them, and taken off again. `git branch --edit-description` ends its value with one.
    if value.as_bytes().ends_with(b"\n") {
        let mut marked = value.to_os_string();
        marked.push("x");
        let value = word(&marked);
        return format!("value={value} && {git} config {how} {key} \"${{value%x}}\"");
    }
    let value = word(value);
    format!("{git} config {how} {key} {value}")
}

/// Printing it would put a password on the screen.
fn holds_password(value: &OsStr) -> bool {
    let value = value.to_string_lossy();
    value.contains("://") && redact_urls(&value) != value
}

/// One word of a shell command. Text that would not survive being shown, such as with characters
/// that reverse the order, is written as the octal numbers of its bytes, for `printf`.
pub(crate) fn word(text: &OsStr) -> String {
    // Two commands must not look alike when their words differ. A space is the one gap that
    // can be shown.
    let shown = text.to_str().filter(|text| {
        printable(text) == *text
            && text.split(' ').all(|part| shown_name(part) == part)
            && !text.contains("://")
    });
    match shown {
        Some(text) => format!("'{}'", text.replace('\'', r"'\''")),
        None => {
            let bytes: String = text
                .as_bytes()
                .iter()
                .map(|byte| format!("\\{byte:03o}"))
                .collect();
            format!("\"$(printf '{bytes}')\"")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// What a shell makes of the word.
    fn read_by_a_shell(text: &str) -> Vec<u8> {
        let script = format!("printf %s {}", word(OsStr::new(text)));
        let output = Command::new("sh")
            .args(["-c", &script])
            .output()
            .expect("sh");
        assert!(output.status.success(), "{script}");
        output.stdout
    }

    #[test]
    fn a_shell_reads_every_word_as_it_was() {
        for text in [
            "feat",
            "-x",
            "it's",
            "a$(touch never)`b`",
            "=cmd;|&<>!",
            "a\u{202e}b",
            "a\u{9b}31mb",
            "fe\u{200c}at\u{3164}",
            "tab\there",
            " padded ",
            "ssh://git@git.example.com/acme/platform.git",
        ] {
            assert_eq!(read_by_a_shell(text), text.as_bytes(), "{text:?}");
        }
    }

    #[test]
    fn hidden_characters_are_not_printed_and_passwords_are_left_out() {
        for hidden in ['\u{202e}', '\u{200c}', '\u{3164}', '\u{a0}'] {
            assert!(!word(OsStr::new(&format!("a{hidden}b"))).contains(hidden));
        }
        let settings = [(
            "branch.a.remote".to_string(),
            "https://me:secret@git.example.com/x".into(),
        )];

        let lost = Lost {
            name: "a",
            tip: Oid::ZERO_SHA1,
            settings: &settings,
        };

        let (command, omitted) = command(Path::new("/r"), &lost);

        assert_eq!(omitted, ["branch.a.remote"]);
        assert!(!command.contains("config"), "{command}");
    }
}
