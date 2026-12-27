//! `git <command> --help` opens the man page, so each command of a release has one, and it tells of
//! every option.

use assert_cmd::Command;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// The list that the release builds, packs and checks.
fn released() -> Vec<&'static str> {
    include_str!("../../../scripts/git-commands.txt")
        .lines()
        .collect()
}

/// The options that `--help` lists, such as `-y` and `--yes`.
fn options_of(help: &str) -> Vec<&str> {
    help.lines()
        .filter(|line| line.trim_start().starts_with('-'))
        .flat_map(|line| {
            line.split_whitespace()
                .take_while(|word| word.starts_with('-'))
        })
        .map(|word| word.trim_end_matches(','))
        .collect()
}

/// The words of the OPTIONS section, without the roff around them.
fn words_under_options(page: &str) -> BTreeSet<String> {
    let (_, rest) = page
        .split_once("\n.SH OPTIONS\n")
        .expect("an OPTIONS section");
    let section = rest.split("\n.SH ").next().unwrap_or(rest);
    let mut text = section.replace("\\-", "-");
    for font in ["\\fB", "\\fI", "\\fR", "\\fP"] {
        text = text.replace(font, " ");
    }
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .map(str::to_string)
        .collect()
}

/// A command that is built but not listed would not be released.
#[test]
fn every_command_of_the_crate_is_released() {
    let manifest = include_str!("../Cargo.toml");
    let built: BTreeSet<&str> = manifest
        .split("[[bin]]")
        .skip(1)
        .filter_map(|bin| {
            bin.lines()
                .find_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
        })
        .collect();
    assert_eq!(built, released().into_iter().collect());
}

#[test]
fn every_option_of_every_command_is_in_its_man_page() {
    let man = Path::new(env!("CARGO_MANIFEST_DIR")).join("man");
    for name in released() {
        let help = Command::cargo_bin(name)
            .expect("binary")
            .arg("--help")
            .assert()
            .success();
        let help = String::from_utf8_lossy(&help.get_output().stdout).into_owned();
        let page = fs::read_to_string(man.join(format!("{name}.1"))).expect("man page");
        let words = words_under_options(&page);
        let options = options_of(&help);
        assert!(options.contains(&"--help"), "no options read from {help}");
        for option in options {
            assert!(
                words.contains(option),
                "{name}.1 does not tell of {option} under OPTIONS"
            );
        }
    }
}
