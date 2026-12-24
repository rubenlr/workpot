#![allow(clippy::disallowed_methods)]

//! `docs/api.md` names every method, error code and event, and no others.

use std::collections::BTreeSet;
use workpot_service::protocol::{error_code, event, method};

/// The names in the first column of the table that starts with `header`.
fn documented(header: &str) -> BTreeSet<String> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/api.md");
    let documentation = std::fs::read_to_string(path).expect("docs/api.md");
    let first_cell = |line: &str| {
        Some(
            line.strip_prefix('|')?
                .split('|')
                .next()?
                .trim()
                .to_string(),
        )
    };
    let rows: Vec<String> = documentation
        .lines()
        .skip_while(|line| first_cell(line).as_deref() != Some(header))
        .map_while(first_cell)
        .skip(2)
        .collect();
    let names: BTreeSet<String> = rows
        .iter()
        .map(|cell| cell.trim_matches('`').to_string())
        .collect();
    assert_eq!(names.len(), rows.len(), "a name is there twice: {rows:?}");
    names
}

fn check(header: &str, known: &[&str]) {
    let known: BTreeSet<String> = known.iter().map(|name| name.to_string()).collect();
    assert_eq!(
        documented(header),
        known,
        "documented (left) and known names"
    );
}

#[test]
fn every_method_is_documented() {
    check("Method", method::ALL);
}

#[test]
fn every_error_code_is_documented() {
    check("Code", error_code::ALL);
}

#[test]
fn every_event_is_documented() {
    check("Event", event::ALL);
}
