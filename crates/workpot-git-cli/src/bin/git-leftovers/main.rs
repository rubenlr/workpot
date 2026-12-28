//! `git leftovers`: lists local branches, each with a label, and deletes the finished ones. It
//! parses arguments, asks and prints; `workpot-git` decides.

mod remove;
mod report;

use clap::Parser;
use remove::Removal;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use workpot_git::branches::Branches;
use workpot_git::delete::Deleter;
use workpot_git::leftovers::list;
use workpot_git::repo::Repo;
use workpot_git_cli::{fetch, say, say_error, start_folder};

/// List local branches with a label: merged, squashed, stacked, gone, new, local or tracked.
/// --delete removes the merged, squashed and stacked ones
#[derive(Parser)]
#[command(name = "git leftovers", bin_name = "git leftovers", version)]
struct Args {
    /// Run as if git was started in this folder
    #[arg(short = 'C', value_name = "PATH")]
    folders: Vec<PathBuf>,
    /// Delete the merged, squashed and stacked branches, asking for each
    #[arg(long)]
    delete: bool,
    /// With --delete: do not ask
    #[arg(short, long, requires = "delete")]
    yes: bool,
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
            say_error(&e);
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
        fetch(&repo, io::stdin().is_terminal())?
    };
    if args.no_fetch && args.delete {
        say(
            "warning: not fetched: branches are judged by the remote branches as they were last fetched",
        );
    }
    let branches = Branches::read(&repo, &[])?;
    let listing = list(&repo, &branches);
    if !args.json {
        report::print_listing(&listing)?;
    }
    let removed = if args.delete {
        let deleter = Deleter::new(&repo, &branches, &listing);
        remove::delete(args, &deleter, &listing)?
    } else {
        Some(Removal::default())
    };
    let asked_nobody = removed.is_none();
    let removal = removed.unwrap_or_default();
    if args.json {
        report::print_json(&listing, &unfetched, &removal)?;
    }
    Ok(listing.skipped.is_empty()
        && listing.unchecked.is_empty()
        && unfetched.is_empty()
        && removal.kept.is_empty()
        && !asked_nobody)
}
