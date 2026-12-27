//! The table, its warnings, and the JSON output.

use crate::remove::Removal;
use crate::say;
use serde::Serialize;
use std::io::{self, Write};
use workpot_git::branches::Skipped;
use workpot_git::delete::Deleted;
use workpot_git::fetch::Unfetched;
use workpot_git::leftovers::{Label, Leftover, Listing};
use workpot_git::unattended::{printable, printable_line};

const SHORT_HASH: usize = 12;

/// The length of the longest label.
const LABEL_WIDTH: usize = 8;

/// Of the JSON output.
const SCHEMA: u32 = 1;

/// The table on stdout, and on stderr what it could not judge.
pub(crate) fn print_listing(listing: &Listing) -> io::Result<()> {
    print_table(&mut io::stdout().lock(), listing)?;
    warn("skipped", &listing.skipped);
    warn("cannot tell whether this landed:", &listing.unchecked);
    Ok(())
}

fn print_table(out: &mut impl Write, listing: &Listing) -> io::Result<()> {
    for branch in &listing.branches {
        let label = branch.label.name();
        write!(
            out,
            "{label:<LABEL_WIDTH$}  {}",
            printable_line(&branch.name)
        )?;
        if let Label::New {
            dropped: Some(commit),
        } = branch.label
        {
            write!(out, "  (took off {:.SHORT_HASH$})", commit.to_string())?;
        }
        writeln!(out)?;
    }
    Ok(())
}

fn warn(what: &str, branches: &[Skipped]) {
    for branch in branches {
        say(&format!(
            "warning: {what} {}: {}",
            printable_line(&branch.name),
            printable_line(&branch.reason)
        ));
    }
}

/// Names are not changed, so that a script can use them. See `docs/git-commands.md`.
#[derive(Serialize)]
struct Report<'a> {
    schema: u32,
    branches: Vec<Row<'a>>,
    skipped: Vec<Problem<'a>>,
    unfetched: Vec<Problem<'a>>,
    unchecked: Vec<Problem<'a>>,
    deleted: Vec<Gone<'a>>,
    kept: Vec<Problem<'a>>,
}

#[derive(Serialize)]
struct Gone<'a> {
    name: &'a str,
    commit: String,
    upstream: Option<&'a str>,
    restore: &'a str,
    note: Option<&'a str>,
}

#[derive(Serialize)]
struct Row<'a> {
    name: &'a str,
    label: &'static str,
    commit: String,
    upstream: Option<&'a str>,
    dropped: Option<String>,
}

#[derive(Serialize)]
struct Problem<'a> {
    name: &'a str,
    reason: String,
}

pub(crate) fn print_json(
    listing: &Listing,
    unfetched: &[Unfetched],
    removal: &Removal,
) -> io::Result<()> {
    let out = &mut io::stdout().lock();
    let skipped = listing
        .skipped
        .iter()
        .map(|skipped| problem(&skipped.name, &skipped.reason));
    let unfetched = unfetched
        .iter()
        .map(|failed| problem(&failed.remote, &failed.reason));
    let report = Report {
        schema: SCHEMA,
        branches: listing.branches.iter().map(row).collect(),
        skipped: skipped.collect(),
        unfetched: unfetched.collect(),
        unchecked: listing
            .unchecked
            .iter()
            .map(|branch| problem(&branch.name, &branch.reason))
            .collect(),
        deleted: removal.deleted.iter().map(gone).collect(),
        kept: removal
            .kept
            .iter()
            .map(|(name, reason)| problem(name, reason))
            .collect(),
    };
    serde_json::to_writer(&mut *out, &report)?;
    writeln!(out)
}

fn gone(deleted: &Deleted) -> Gone<'_> {
    Gone {
        name: &deleted.name,
        commit: deleted.commit.to_string(),
        upstream: deleted.upstream.as_deref(),
        restore: &deleted.restore,
        note: deleted.note.as_deref(),
    }
}

fn row(branch: &Leftover) -> Row<'_> {
    Row {
        name: &branch.name,
        label: branch.label.name(),
        commit: branch.tip.to_string(),
        upstream: branch.own_upstream.as_deref(),
        dropped: match branch.label {
            Label::New { dropped } => dropped.map(|commit| commit.to_string()),
            _ => None,
        },
    }
}

fn problem<'a>(name: &'a str, reason: &str) -> Problem<'a> {
    Problem {
        name,
        reason: printable(reason),
    }
}
