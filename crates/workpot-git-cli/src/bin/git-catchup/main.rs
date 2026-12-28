//! `git catchup`: brings the current branch, or all open ones, up to date. It parses arguments
//! and prints; `workpot-git` decides and acts.

mod all;
mod report;

use clap::Parser;
use report::Report;
use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::process::ExitCode;
use workpot_git::branches::Branches;
use workpot_git::catchup::{
    Outcome, Plan, Pushed, Request, Runner, Session, Skip, execute, remove_left_worktrees,
};
use workpot_git::fetch::Unfetched;
use workpot_git::repo::Repo;
use workpot_git::unattended::{printable, printable_line};
use workpot_git_cli::interrupt::Interrupts;
use workpot_git_cli::{AMBIGUOUS, NO_BASE, fetch, say, say_error, start_folder};

/// Bring the current branch up to date: update it from its upstream, then merge its bases into
/// it, or rebase it onto its base. With --all, every open branch. What fails is undone, and
/// nothing is pushed without --push
#[derive(Parser)]
#[command(name = "git catchup", bin_name = "git catchup", version)]
struct Args {
    /// Run as if git was started in this folder
    #[arg(short = 'C', value_name = "PATH")]
    folders: Vec<PathBuf>,
    /// Every open local branch, each after its bases
    #[arg(long)]
    all: bool,
    /// Also push the branch to its own upstream
    #[arg(long)]
    push: bool,
    /// Rebase instead of merging. Only for a branch with one base and no merge commits
    #[arg(long)]
    rebase: bool,
    /// Let the push replace commits of the upstream that a rebase has rewritten
    #[arg(long, requires_all = ["push", "rebase"])]
    force_with_lease: bool,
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
    if args.all {
        return all::run(args, &repo);
    }
    let session = Session::start(&repo)?;
    if !args.dry_run {
        remove_left(&repo);
    }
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
    let plan = if args.rebase {
        session.plan_rebase(&repo, &branches, &request, args.force_with_lease)?
    } else {
        session.plan(&repo, &branches, &request)?
    };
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

/// Remove what a run that died left behind. That it cannot be done is no reason to stop.
fn remove_left(repo: &Repo) {
    match remove_left_worktrees(repo) {
        Ok(kept) => {
            for folder in kept {
                say(&format!(
                    "warning: a temporary worktree holds something and is left: {}; look there, then remove it with `git worktree remove --force`",
                    printable_line(&folder.to_string_lossy())
                ));
            }
        }
        Err(e) => say(&format!(
            "warning: cannot look for temporary worktrees that were left: {}",
            printable(&e.to_string())
        )),
    }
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
        Some(Outcome::Failed(_) | Outcome::Stale(_)) => true,
        Some(Outcome::Done { pushed, .. }) => matches!(pushed, Pushed::Failed(_)),
        None => false,
    };
    if failed || plan.push.refused() || !unfetched.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
