//! `git leftovers`: lists local branches, each with a label, and deletes the finished ones. It
//! parses arguments, asks and prints; `workpot-git` decides.

use clap::Parser;
use serde::Serialize;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
use workpot_git::branches::{Branches, Skipped};
use workpot_git::delete::{Deleted, Deleter, Outcome};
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
    if args.no_fetch && args.delete {
        eprintln!(
            "warning: not fetched: branches are judged by the remote branches as they were last fetched"
        );
    }
    let branches = Branches::read(&repo, &[])?;
    let listing = list(&repo, &branches);
    let out = &mut io::stdout().lock();
    if !args.json {
        print_table(out, &listing)?;
        warn("skipped", &listing.skipped);
        warn("cannot tell whether this landed:", &listing.unchecked);
    }
    let mut removal = Removal::default();
    let mut asked_nobody = false;
    if args.delete {
        // With JSON the list is printed at the end, so there is nothing to answer from.
        let can_ask = !args.json && io::stdin().is_terminal() && io::stderr().is_terminal();
        if args.yes || can_ask {
            let deleter = Deleter::new(&repo, &branches, &listing);
            delete(out, args, &deleter, &listing, &mut removal)?;
        } else {
            asked_nobody = true;
            eprintln!("nothing deleted: without a terminal to ask on, or with --json, add -y");
        }
    }
    if args.json {
        print_json(out, &listing, &unfetched, &removal).inspect_err(|_| {
            // The only record of what is gone.
            removal
                .deleted
                .iter()
                .for_each(|gone| eprintln!("{}", told(gone)));
        })?;
    }
    Ok(listing.skipped.is_empty()
        && listing.unchecked.is_empty()
        && unfetched.is_empty()
        && removal.kept.is_empty()
        && !asked_nobody)
}

/// What `--delete` did.
#[derive(Default)]
struct Removal {
    deleted: Vec<Deleted>,
    /// Finished branches that stayed for another reason than the answer of the user: names and
    /// reasons.
    kept: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Yes,
    No,
    All,
    Quit,
}

fn delete(
    out: &mut impl Write,
    args: &Args,
    deleter: &Deleter<'_>,
    listing: &Listing,
    removal: &mut Removal,
) -> io::Result<()> {
    let mut all = args.yes;
    let finished = listing
        .branches
        .iter()
        .filter(|branch| branch.label.is_finished());
    for branch in finished {
        match deleter.kept(branch) {
            Ok(None) => {}
            Ok(Some(why)) => {
                removal.keep(&branch.name, why.to_string());
                continue;
            }
            Err(e) => {
                removal.keep(&branch.name, e.to_string());
                continue;
            }
        }
        if !all {
            match ask(&mut io::stdin().lock(), &mut io::stderr(), branch)? {
                Answer::Yes => {}
                Answer::No => continue,
                Answer::All => all = true,
                Answer::Quit => break,
            }
        }
        match deleter.delete(branch) {
            Ok(Outcome::Deleted(gone)) => {
                if !args.json {
                    writeln!(out, "{}", told(&gone))
                        .inspect_err(|_| eprintln!("{}", told(&gone)))?;
                }
                removal.deleted.push(gone);
            }
            Ok(Outcome::Kept(why)) => removal.keep(&branch.name, why.to_string()),
            Err(e) => removal.keep(&branch.name, e.to_string()),
        }
    }
    Ok(())
}

impl Removal {
    fn keep(&mut self, name: &str, reason: String) {
        let reason = printable(&reason);
        eprintln!("kept {}: {reason}", printable_line(name));
        self.kept.push((name.to_string(), reason));
    }
}

/// Ask until the answer is one. An empty line is no, and the end of the input is quit.
fn ask(input: &mut impl BufRead, prompt: &mut impl Write, branch: &Leftover) -> io::Result<Answer> {
    loop {
        write!(
            prompt,
            "delete {} ({})? [y/N/all/quit] ",
            printable_line(&branch.name),
            branch.label.name()
        )?;
        prompt.flush()?;
        let mut line = Vec::new();
        if input.read_until(b'\n', &mut line)? == 0 {
            writeln!(prompt)?;
            return Ok(Answer::Quit);
        }
        if let Some(answer) = answer(&String::from_utf8_lossy(&line)) {
            return Ok(answer);
        }
    }
}

fn answer(line: &str) -> Option<Answer> {
    match line.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Some(Answer::Yes),
        "" | "n" | "no" => Some(Answer::No),
        "a" | "all" => Some(Answer::All),
        "q" | "quit" => Some(Answer::Quit),
        _ => None,
    }
}

/// The lines for a branch that was deleted.
fn told(gone: &Deleted) -> String {
    let upstream = gone
        .upstream
        .as_deref()
        .map(|upstream| format!(", upstream {}", printable_line(upstream)))
        .unwrap_or_default();
    // The command is made to be pasted as it is.
    let mut text = format!(
        "deleted {} (was {}{upstream})\n  restore: {}",
        printable_line(&gone.name),
        gone.commit,
        gone.restore
    );
    if let Some(note) = &gone.note {
        text.push_str("\n  ");
        text.push_str(note);
    }
    text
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

fn print_json(
    out: &mut impl Write,
    listing: &Listing,
    unfetched: &[Unfetched],
    removal: &Removal,
) -> io::Result<()> {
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
