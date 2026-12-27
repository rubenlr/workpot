//! `git leftovers`: lists local branches, each with a label. It parses arguments and prints;
//! `workpot-git` decides.

use clap::Parser;
use serde::Serialize;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use workpot_git::branches::{Branches, Skipped};
use workpot_git::fetch::{Asking, Unfetched, fetch_all};
use workpot_git::leftovers::{Label, Leftover, Listing, list};
use workpot_git::repo::Repo;
use workpot_git::unattended::{Patience, printable, printable_line};

/// For a fetch that no user waits for.
const FETCH_LIMIT: Duration = Duration::from_secs(120);

const SHORT_HASH: usize = 12;

/// The length of the longest label.
const LABEL_WIDTH: usize = 8;

/// Of the JSON output.
const SCHEMA: u32 = 1;

/// List local branches with a label: merged, squashed, stacked, gone, new, local or tracked
#[derive(Parser)]
#[command(name = "git leftovers", bin_name = "git leftovers", version)]
struct Args {
    /// Run as if git was started in this folder
    #[arg(short = 'C', value_name = "PATH")]
    folders: Vec<PathBuf>,
    /// Use the remote branches as they were last fetched
    #[arg(long)]
    no_fetch: bool,
    /// Print JSON
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    env_logger::init();
    match run(&Args::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {}", printable(&format!("{e:#}")));
            ExitCode::FAILURE
        }
    }
}

/// `Ok(false)` when something was skipped or failed.
fn run(args: &Args) -> anyhow::Result<bool> {
    let repo = Repo::discover(&start_folder(&args.folders))?;
    let unfetched = if args.no_fetch {
        Vec::new()
    } else {
        fetch(&repo)?
    };
    let listing = list(&repo, &Branches::read(&repo, &[])?);
    let out = &mut io::stdout().lock();
    if args.json {
        print_json(out, &listing, &unfetched)?;
    } else {
        print_table(out, &listing)?;
        warn("skipped", &listing.skipped);
        warn("cannot tell whether this landed:", &listing.unchecked);
    }
    Ok(listing.skipped.is_empty() && listing.unchecked.is_empty() && unfetched.is_empty())
}

/// As git reads `-C`: each one starts from the one before.
fn start_folder(folders: &[PathBuf]) -> PathBuf {
    folders
        .iter()
        .fold(PathBuf::from("."), |folder, next| folder.join(next))
}

fn fetch(repo: &Repo) -> anyhow::Result<Vec<Unfetched>> {
    let asking = if io::stdin().is_terminal() {
        Asking::User
    } else {
        Asking::Nobody(Patience {
            limit: FETCH_LIMIT,
            wanted: &|| true,
        })
    };
    let unfetched = fetch_all(repo, asking)?;
    for failed in &unfetched {
        eprintln!(
            "warning: cannot fetch {}, so what is known of it may be old: {}",
            printable_line(&failed.remote),
            printable(&failed.reason)
        );
    }
    Ok(unfetched)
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
        eprintln!(
            "warning: {what} {}: {}",
            printable_line(&branch.name),
            printable_line(&branch.reason)
        );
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

fn print_json(out: &mut impl Write, listing: &Listing, unfetched: &[Unfetched]) -> io::Result<()> {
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
    };
    serde_json::to_writer(&mut *out, &report)?;
    writeln!(out)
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
