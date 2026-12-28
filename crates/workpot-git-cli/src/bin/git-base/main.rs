//! `git base`: the bases of a branch or commit. It parses arguments and prints; `workpot-git`
//! decides.

mod report;

use clap::Parser;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use workpot_git::base::{Answer, Base, Choice, Finder, Found, Graph, Reason, Setting, Status};
use workpot_git::branches::Branches;
use workpot_git::repo::Repo;
use workpot_git::unattended::shown_name;
use workpot_git_cli::doubts::{names, say_rest};
use workpot_git_cli::{print_json, say, say_error, short_hash, start_folder};

/// The exit code for a base that is not sure.
const AMBIGUOUS: u8 = 3;

/// The exit code when there is no base.
const NO_BASE: u8 = 4;

/// Show the bases of a branch or commit: the branch that it was created from, and those merged
/// into it later. Prints the names of the top bases, in the order in which they are merged
#[derive(Parser)]
#[command(name = "git base", bin_name = "git base", version)]
struct Args {
    /// Run as if git was started in this folder
    #[arg(short = 'C', value_name = "PATH")]
    folders: Vec<PathBuf>,
    /// Show every base, how it was found and how they are built on each other
    #[arg(short, long)]
    verbose: bool,
    /// Print JSON
    #[arg(long)]
    json: bool,
    /// A branch or commit; the current branch without it
    #[arg(value_name = "BRANCH|COMMIT", default_value = "HEAD")]
    revision: String,
}

fn exit_code(status: Status) -> ExitCode {
    match status {
        Status::Found => ExitCode::SUCCESS,
        Status::Ambiguous => ExitCode::from(AMBIGUOUS),
        Status::NoBase | Status::Protected => ExitCode::from(NO_BASE),
    }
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
    let branches = Branches::read(&repo, &[])?;
    let mut finder = Finder::new(&repo, &branches)?;
    let found = finder.find(&args.revision, &[])?;
    let choices = finder.settle(&found)?;
    if args.json {
        unless_closed(print_json(&report::report(&found, &choices)))?;
    } else {
        print_text(args.verbose, &finder, &found, &choices)?;
    }
    Ok(exit_code(found.answer.status()))
}

/// A reader that has enough, such as `head -1`, is no error.
fn unless_closed(written: io::Result<()>) -> io::Result<()> {
    written.or_else(|e| match e.kind() {
        io::ErrorKind::BrokenPipe => Ok(()),
        _ => Err(e),
    })
}

/// The bases on stdout; the doubts and what else there is to say on stderr.
fn print_text(
    verbose: bool,
    finder: &Finder,
    found: &Found,
    choices: &[Vec<Choice>],
) -> io::Result<()> {
    let Answer::Bases(graph) = &found.answer else {
        if verbose {
            say("this branch is protected: it has no base");
        }
        return Ok(());
    };
    let written = write_bases(verbose, finder, found.answer.status(), graph);
    say_rest(found, graph, choices);
    unless_closed(written)
}

fn write_bases(verbose: bool, finder: &Finder, status: Status, graph: &Graph) -> io::Result<()> {
    let out = &mut io::stdout().lock();
    if verbose {
        for base in &graph.bases {
            print_base(out, base)?;
        }
    } else if status == Status::Found {
        // A list that may lack a base is not given to a script.
        for base in graph.top() {
            let name = finder.written_name(&base.refname);
            writeln!(out, "{}", shown_name(name))?;
        }
    }
    Ok(())
}

fn print_base(out: &mut impl Write, base: &Base) -> io::Result<()> {
    let top = if base.top { "  (top)" } else { "" };
    writeln!(out, "{}{top}", shown_name(&base.name))?;
    writeln!(out, "  found: {}", how(&base.reason))?;
    writeln!(out, "  fork: {}", short_hash(base.fork))?;
    if !base.finished.is_empty() {
        writeln!(out, "  in place of finished: {}", names(&base.finished))?;
    }
    if !base.below.is_empty() {
        writeln!(out, "  bases below: {}", names(&base.below))?;
    }
    for behind in &base.behind {
        let commits = if behind.commits == 1 {
            "commit"
        } else {
            "commits"
        };
        writeln!(
            out,
            "  behind: {} by {} {commits}",
            shown_name(&behind.name),
            behind.commits
        )?;
    }
    Ok(())
}

fn how(reason: &Reason) -> String {
    match reason {
        Reason::Explicit(Setting::Config) => "named by branch.<name>.base".to_string(),
        Reason::Explicit(Setting::Caller) => "named by the caller".to_string(),
        Reason::CreatedFrom => "created from it".to_string(),
        Reason::Contained => "a parent that is contained".to_string(),
        Reason::Finished => "a parent whose work landed".to_string(),
        Reason::Target => "the target that was left last".to_string(),
        Reason::Tie => "the default branch, as several targets are equally near".to_string(),
        Reason::Joined(commit) => format!("merged in with {}", short_hash(*commit)),
    }
}
