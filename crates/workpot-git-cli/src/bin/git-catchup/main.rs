//! `git catchup`: brings the current branch up to date. It parses arguments and prints;
//! `workpot-git` decides and acts.

mod report;

use clap::Parser;
use report::Report;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use workpot_git::branches::Branches;
use workpot_git::catchup::{Outcome, Plan, Push, Pushed, Request, Runner, Session, Skip, execute};
use workpot_git::fetch::{Asking, Unfetched, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::{Patience, printable, printable_line};
use workpot_git_cli::interrupt::Interrupts;
use workpot_git_cli::{say, say_error, start_folder};

/// For a fetch that no user waits for.
const FETCH_LIMIT: Duration = Duration::from_secs(120);

/// The exit code for a base that is not sure.
const AMBIGUOUS: u8 = 3;

/// The exit code when there is no base.
const NO_BASE: u8 = 4;

/// Bring the current branch up to date: update it from its upstream, then merge its bases into
/// it. A merge that fails is undone, and nothing is pushed without --push
#[derive(Parser)]
#[command(name = "git catchup", bin_name = "git catchup", version)]
struct Args {
    /// Run as if git was started in this folder
    #[arg(short = 'C', value_name = "PATH")]
    folders: Vec<PathBuf>,
    /// Also push the branch to its own upstream
    #[arg(long)]
    push: bool,
    /// Show what would happen, and change no branch and no file
    #[arg(long)]
    dry_run: bool,
    /// Use the remote branches as they were last fetched
    #[arg(long, conflicts_with = "push")]
    no_fetch: bool,
    /// Print JSON
    #[arg(long)]
    json: bool,
}

fn main() -> ExitCode {
    env_logger::init();
    run(&Args::parse()).unwrap_or_else(|e| {
        say_error(&e);
        ExitCode::FAILURE
    })
}

fn run(args: &Args) -> anyhow::Result<ExitCode> {
    let repo = Repo::discover(&start_folder(&args.folders))?;
    let session = Session::start(&repo)?;
    let at_terminal = io::stdin().is_terminal();
    let unfetched = if args.no_fetch {
        Vec::new()
    } else {
        fetch(&repo, at_terminal)?
    };
    let branches = Branches::read(&repo, &[])?;
    let request = Request {
        push: args.push,
        fetched: !args.no_fetch,
        unfetched: &unfetched,
    };
    let plan = session.plan(&repo, &branches, &request)?;
    if args.dry_run {
        Report::new(&plan, &unfetched, None).print(args.json)?;
        return Ok(exit_code(&plan, None, &unfetched));
    }
    // A signal waits until the branch is back where it was, and this is said.
    let interrupts = Interrupts::watch()?;
    interrupts.held_back(|| {
        let outcome = execute(
            &repo,
            &plan,
            &mut Runner {
                at_terminal,
                stop: &|| interrupts.pending(),
                show: &mut |printed| say(printed),
            },
        );
        Report::new(&plan, &unfetched, Some(&outcome)).print(args.json)?;
        Ok(exit_code(&plan, Some(&outcome), &unfetched))
    })
}

fn exit_code(plan: &Plan, outcome: Option<&Outcome>, unfetched: &[Unfetched]) -> ExitCode {
    if let Some(skip) = &plan.skip {
        return match skip {
            Skip::Ambiguous => ExitCode::from(AMBIGUOUS),
            Skip::Protected | Skip::NoBase => ExitCode::from(NO_BASE),
            _ => ExitCode::FAILURE,
        };
    }
    let failed = match outcome {
        Some(Outcome::Failed(_)) => true,
        Some(Outcome::Done { pushed, .. }) => matches!(pushed, Pushed::Failed(_)),
        None => false,
    };
    let not_pushed = !matches!(
        plan.push,
        Push::NotAsked | Push::To { .. } | Push::UpToDate { .. }
    );
    if failed || not_pushed || !unfetched.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn fetch(repo: &Repo, at_terminal: bool) -> anyhow::Result<Vec<Unfetched>> {
    let asking = if at_terminal {
        Asking::User
    } else {
        Asking::Nobody(Patience {
            limit: FETCH_LIMIT,
            wanted: &|| true,
        })
    };
    let unfetched = fetch_all(repo, asking)?;
    for failed in &unfetched {
        say(&format!(
            "warning: cannot fetch {}, so what is known of it may be old: {}",
            printable_line(&failed.remote),
            printable(&failed.reason)
        ));
    }
    Ok(unfetched)
}
