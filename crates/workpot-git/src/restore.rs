//! The command that brings a deleted branch back. It is pasted into a shell, and a name of a
//! branch is written by other people, so no character of it may mean something to the shell.

use crate::Oid;
use crate::unattended::printable;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// One `git config` entry of a branch: the full key and its value.
pub(crate) type Setting = (String, String);

/// A POSIX shell command that creates `name` at `tip` again, with its settings. It does nothing
/// when a branch of that name exists. The second value is the keys that are left out, because
/// their value holds what may be a password.
pub(crate) fn command<'a>(
    git_dir: &Path,
    name: &str,
    tip: Oid,
    settings: &'a [Setting],
) -> (String, Vec<&'a str>) {
    let git = format!("git --git-dir={}", word(git_dir.as_os_str()));
    let mut steps = vec![create(&git, name, tip)];
    let mut omitted = Vec::new();
    let mut seen = HashSet::new();
    for (key, value) in settings {
        if holds_password(value) {
            omitted.push(key.as_str());
            continue;
        }
        // The first value replaces what may be left, the others are added to it.
        let how = if seen.insert(key) {
            "--replace-all"
        } else {
            "--add"
        };
        let (key, value) = (word(OsStr::new(key)), word(OsStr::new(value)));
        steps.push(format!("{git} config {how} {key} {value}"));
    }
    (steps.join(" && "), omitted)
}

fn create(git: &str, name: &str, tip: Oid) -> String {
    // `git branch` refuses a name that starts with `-`, although git can have such a branch.
    if name.starts_with('-') {
        let refname = word(OsStr::new(&format!("refs/heads/{name}")));
        return format!("{git} update-ref {refname} {tip} ''");
    }
    format!("{git} branch {} {tip}", word(OsStr::new(name)))
}

/// Printing it would put a password on the screen.
fn holds_password(value: &str) -> bool {
    value.contains("://") && printable(value) != value
}

/// One word of a shell command. Text that would not survive being shown, such as with characters
/// that reverse the order, is written as the octal numbers of its bytes, for `printf`.
fn word(text: &OsStr) -> String {
    let shown = text.to_str().filter(|text| {
        printable(text) == *text && !text.contains(['\n', '\t']) && !text.contains("://")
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
            "tab\there",
            " padded ",
            "ssh://git@git.example.com/acme/platform.git",
        ] {
            assert_eq!(read_by_a_shell(text), text.as_bytes(), "{text:?}");
        }
    }

    #[test]
    fn hidden_characters_are_not_printed_and_passwords_are_left_out() {
        assert!(!word(OsStr::new("a\u{202e}b")).contains('\u{202e}'));
        let settings = [(
            "branch.a.remote".to_string(),
            "https://me:secret@git.example.com/x".to_string(),
        )];

        let (command, omitted) = command(Path::new("/r"), "a", Oid::ZERO_SHA1, &settings);

        assert_eq!(omitted, ["branch.a.remote"]);
        assert!(!command.contains("config"), "{command}");
    }
}
