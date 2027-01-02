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
    Outcome, Plan, Request, Runner, Session, Skip, execute, removal_of_left_worktree,
    remove_left_worktrees,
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
    let fetched = Fetched::new(args, &repo)?;
    let (branches, unfetched) = (&fetched.branches, &fetched.unfetched);
    let request = fetched.request(args);
    let plan = if args.rebase {
        session.plan_rebase(&repo, branches, &request, args.force_with_lease)?
    } else {
        session.plan(&repo, branches, &request)?
    };
    if args.dry_run {
        Report::new(&plan, unfetched, None)
            .coloured(coloured(&repo))
            .print(args.json)?;
        return Ok(exit_code(&plan, None, unfetched));
    }
    uninterrupted(fetched.at_terminal, |runner| {
        let outcome = execute(&repo, &plan, runner);
        Report::new(&plan, unfetched, Some(&outcome))
            .coloured(coloured(&repo))
            .print(args.json)?;
        Ok(exit_code(&plan, Some(&outcome), unfetched))
    })?
}

/// Whether to colour what goes to stdout: as the settings of git say, and not with `NO_COLOR`.
fn coloured(repo: &Repo) -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty()) {
        return false;
    }
    let terminal = io::stdout().is_terminal().to_string();
    let asked = repo
        .git()
        .args(["config", "--get-colorbool", "color.ui", &terminal])
        .output();
    match asked {
        Ok(output) => output.stdout.trim_ascii() == b"true",
        Err(e) => {
            log::warn!("cannot ask git about colours: {e}");
            false
        }
    }
}

/// What both runs know before they plan.
struct Fetched {
    at_terminal: bool,
    unfetched: Vec<Unfetched>,
    branches: Branches,
}

impl Fetched {
    /// Fetch, unless told not to, and read the branches.
    fn new(args: &Args, repo: &Repo) -> anyhow::Result<Self> {
        let at_terminal = io::stdin().is_terminal();
        let unfetched = if args.no_fetch {
            Vec::new()
        } else {
            fetch(repo, at_terminal)?
        };
        Ok(Self {
            at_terminal,
            unfetched,
            branches: Branches::read(repo, &[])?,
        })
    }

    fn request(&self, args: &Args) -> Request<'_> {
        Request {
            push: args.push,
            fetched: !args.no_fetch,
            unfetched: &self.unfetched,
        }
    }
}

/// Do `work` with git. A signal waits until the branch at work is back where it was, and this is
/// said: `work` does both.
fn uninterrupted<T>(at_terminal: bool, work: impl FnOnce(&mut Runner<'_>) -> T) -> io::Result<T> {
    let interrupts = Interrupts::watch()?;
    Ok(interrupts.held_back(|| {
        work(&mut Runner {
            at_terminal,
            stop: &|| interrupts.pending(),
            show: &mut |printed| say(printed),
        })
    }))
}

/// Remove what a run that died left behind. That it cannot be done is no reason to stop.
fn remove_left(repo: &Repo) {
    match remove_left_worktrees(repo) {
        Ok(kept) => {
            for folder in kept {
                say(&format!(
                    "warning: a temporary worktree holds something and is left: {}; look there, then remove it with `{}`, or with `rm -r` when `git worktree list` does not name it",
                    printable_line(&folder.to_string_lossy()),
                    removal_of_left_worktree(&folder)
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
    let incomplete = outcome.is_some_and(Outcome::incomplete);
    if incomplete || plan.push.refused() || !unfetched.is_empty() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
