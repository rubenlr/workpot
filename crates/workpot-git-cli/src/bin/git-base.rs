//! `git base`: the bases of a branch or commit. It parses arguments and prints; `workpot-git`
//! decides.

use clap::Parser;
use serde::Serialize;
use std::collections::HashSet;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use workpot_git::base::{
    Ambiguity, Answer, Base, Choice, Doubt, Finder, Found, Graph, Note, Reason, Setting,
};
use workpot_git::branches::Branches;
use workpot_git::repo::Repo;
use workpot_git::unattended::{printable_line, shown_name};
use workpot_git_cli::{print_json, say, say_error, start_folder};

/// Of the JSON output.
const SCHEMA: u32 = 1;

const SHORT_HASH: usize = 12;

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

/// What can be said of the answer as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Status {
    Found,
    /// A base is in doubt or missing, or the bases have no order.
    Ambiguous,
    NoBase,
    Protected,
}

impl Status {
    fn of(answer: &Answer) -> Self {
        match answer {
            Answer::Protected => Self::Protected,
            Answer::Bases(graph)
                if graph.bases.is_empty()
                    && graph.ambiguous.is_empty()
                    && graph.unordered.is_empty() =>
            {
                Self::NoBase
            }
            Answer::Bases(graph) if graph.must_skip() => Self::Ambiguous,
            Answer::Bases(_) => Self::Found,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Found => "found",
            Self::Ambiguous => "ambiguous",
            Self::NoBase => "no-base",
            Self::Protected => "protected",
        }
    }

    fn exit_code(self) -> ExitCode {
        match self {
            Self::Found => ExitCode::SUCCESS,
            Self::Ambiguous => ExitCode::from(AMBIGUOUS),
            Self::NoBase | Self::Protected => ExitCode::from(NO_BASE),
        }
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
    let status = Status::of(&found.answer);
    if args.json {
        print_json(&report(&found, status, &choices))?;
    } else {
        print_text(args, &found, status, &choices)?;
    }
    Ok(status.exit_code())
}

/// The bases on stdout; the doubts and what else there is to say on stderr.
fn print_text(
    args: &Args,
    found: &Found,
    status: Status,
    choices: &[Vec<Choice>],
) -> io::Result<()> {
    let out = &mut io::stdout().lock();
    let Answer::Bases(graph) = &found.answer else {
        if args.verbose {
            say("this branch is protected: it has no base");
        }
        return Ok(());
    };
    if args.verbose {
        for base in &graph.bases {
            print_base(out, base)?;
        }
    } else if status == Status::Found {
        // A list that may lack a base is not given to a script.
        for base in graph.top() {
            writeln!(out, "{}", shown_name(&base.name))?;
        }
    }
    say_rest(found, graph, choices);
    Ok(())
}

fn print_base(out: &mut impl Write, base: &Base) -> io::Result<()> {
    let top = if base.top { "  (top)" } else { "" };
    writeln!(out, "{}{top}", shown_name(&base.name))?;
    writeln!(out, "  found: {}", how(&base.reason))?;
    writeln!(out, "  fork: {}", short(&base.fork.to_string()))?;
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
        Reason::Joined(commit) => format!("merged in with {}", short(&commit.to_string())),
    }
}

fn short(hash: &str) -> &str {
    hash.get(..SHORT_HASH).unwrap_or(hash)
}

fn names(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().map(|name| shown_name(name)).collect();
    shown.join(", ")
}

fn say_rest(found: &Found, graph: &Graph, choices: &[Vec<Choice>]) {
    for branch in &found.unjudged {
        say(&format!(
            "warning: cannot judge {}: {}",
            shown_name(&branch.name),
            printable_line(&branch.reason)
        ));
    }
    for note in &graph.notes {
        say(&noted(note));
    }
    for branches in &graph.unordered {
        say(&format!(
            "ambiguous: {} are each other's base; set branch.<name>.base of one of them, without the other",
            names(branches)
        ));
    }
    // Two doubts can have the same way out: it is printed once.
    let mut printed = HashSet::new();
    let mut branches = HashSet::new();
    let mut several = false;
    for (ambiguity, choices) in graph.ambiguous.iter().zip(choices) {
        say(&format!("ambiguous: {}", doubted(&ambiguity.doubt)));
        for candidate in &ambiguity.candidates {
            say(&format!("  candidate: {}", shown_name(&candidate.name)));
        }
        let new: Vec<&Choice> = choices
            .iter()
            .filter(|choice| printed.insert(&choice.command))
            .collect();
        if !new.is_empty() {
            let of: HashSet<&str> = new.iter().map(|choice| choice.branch.as_str()).collect();
            several |= of.into_iter().any(|branch| !branches.insert(branch));
            say("set the base with one of:");
            for choice in new {
                say(&format!("  {}", choice.command));
            }
        } else if choices.is_empty() {
            say(why_no_command(found, &ambiguity.doubt).as_str());
        }
    }
    if several {
        say(
            "branch.<name>.base replaces the whole list: add the choice for each other doubt with `git config --add`",
        );
    }
}

fn why_no_command(found: &Found, doubt: &Doubt) -> String {
    if matches!(doubt, Doubt::Finished(_)) {
        "no setting helps: the check has to work first".to_string()
    } else if found.branch.is_none() {
        format!(
            "only a local branch can have its base set: make one with `git branch <name> {}`, then run `git base <name>`",
            found.tip
        )
    } else {
        "set branch.<name>.base of the branch in doubt; it has to be a local branch".to_string()
    }
}

fn doubted(doubt: &Doubt) -> String {
    match doubt {
        Doubt::Source => "which branch it was created from".to_string(),
        Doubt::Merge(commit) => format!(
            "which branch was merged with {}",
            short(&commit.to_string())
        ),
        Doubt::Ref(name) => format!("which ref is meant by {}", shown_name(name)),
        Doubt::Order(branch) => format!(
            "whether another base is below {}, whose own bases are not clear",
            shown_name(branch)
        ),
        Doubt::Finished(branch) => {
            format!("whether {} is finished", shown_name(branch))
        }
    }
}

fn noted(note: &Note) -> String {
    let named_by = |by: &Setting| match by {
        Setting::Config => "branch.<name>.base",
        Setting::Caller => "the caller",
    };
    match note {
        Note::ExplicitGone { name, by } => format!(
            "warning: {} names {}, which does not exist",
            named_by(by),
            shown_name(name)
        ),
        Note::ExplicitItself { name, by } => format!(
            "warning: {} names {}, which is the branch itself",
            named_by(by),
            shown_name(name)
        ),
        Note::SourceGone { name } => format!(
            "note: it was created from {}, which no longer exists and has not landed",
            shown_name(name)
        ),
        Note::MergedGone { name, commit } => {
            let name = name
                .as_deref()
                .map_or_else(|| "a branch".to_string(), shown_name);
            format!(
                "note: {name}, merged with {}, no longer exists and has not landed",
                short(&commit.to_string())
            )
        }
        Note::NoCommonHistory { name } => {
            let name = name
                .as_deref()
                .map_or_else(|| "any target".to_string(), shown_name);
            format!("warning: there is no common history with {name}")
        }
        Note::Cycle(path) => format!(
            "warning: explicit bases of finished branches lead in a circle: {}",
            names(path)
        ),
    }
}

/// Names are not changed, so that a script can use them. See `docs/git-commands.md`.
#[derive(Serialize)]
struct Report<'a> {
    schema: u32,
    status: &'static str,
    branch: Option<&'a str>,
    commit: String,
    bases: Vec<Row<'a>>,
    doubts: Vec<Doubted<'a>>,
    unordered: &'a [Vec<String>],
    notes: Vec<Noted<'a>>,
    unjudged: Vec<Problem<'a>>,
}

#[derive(Serialize)]
struct Row<'a> {
    name: &'a str,
    #[serde(rename = "ref")]
    refname: &'a str,
    commit: String,
    fork: String,
    reason: &'static str,
    merge: Option<String>,
    top: bool,
    below: &'a [String],
    behind: Vec<Lacks<'a>>,
    finished: &'a [String],
}

#[derive(Serialize)]
struct Lacks<'a> {
    name: &'a str,
    commits: usize,
}

#[derive(Serialize)]
struct Doubted<'a> {
    doubt: &'static str,
    name: Option<&'a str>,
    merge: Option<String>,
    candidates: Vec<Proposed<'a>>,
    settle: Vec<Settling<'a>>,
}

#[derive(Serialize)]
struct Proposed<'a> {
    name: &'a str,
    #[serde(rename = "ref")]
    refname: &'a str,
    fork: Option<String>,
}

#[derive(Serialize)]
struct Settling<'a> {
    branch: &'a str,
    base: &'a str,
    command: &'a str,
}

#[derive(Serialize, Default)]
struct Noted<'a> {
    note: &'static str,
    name: Option<&'a str>,
    by: Option<&'static str>,
    merge: Option<String>,
    path: &'a [String],
}

#[derive(Serialize)]
struct Problem<'a> {
    name: &'a str,
    reason: String,
}

fn report<'a>(found: &'a Found, status: Status, choices: &'a [Vec<Choice>]) -> Report<'a> {
    let graph = match &found.answer {
        Answer::Bases(graph) => Some(graph),
        Answer::Protected => None,
    };
    Report {
        schema: SCHEMA,
        status: status.name(),
        branch: found.branch.as_deref(),
        commit: found.tip.to_string(),
        bases: graph.map_or_else(Vec::new, |g| g.bases.iter().map(row).collect()),
        doubts: graph.map_or_else(Vec::new, |g| {
            g.ambiguous
                .iter()
                .zip(choices)
                .map(|(ambiguity, choices)| doubt_row(ambiguity, choices))
                .collect()
        }),
        unordered: graph.map_or(&[], |g| &g.unordered),
        notes: graph.map_or_else(Vec::new, |g| g.notes.iter().map(note_row).collect()),
        unjudged: found
            .unjudged
            .iter()
            .map(|branch| Problem {
                name: &branch.name,
                reason: printable_line(&branch.reason),
            })
            .collect(),
    }
}

fn row(base: &Base) -> Row<'_> {
    let (reason, merge) = match &base.reason {
        Reason::Explicit(Setting::Config) => ("config", None),
        Reason::Explicit(Setting::Caller) => ("caller", None),
        Reason::CreatedFrom => ("created-from", None),
        Reason::Contained => ("contained", None),
        Reason::Finished => ("finished-parent", None),
        Reason::Target => ("target", None),
        Reason::Tie => ("default-on-tie", None),
        Reason::Joined(commit) => ("joined", Some(commit.to_string())),
    };
    Row {
        name: &base.name,
        refname: &base.refname,
        commit: base.tip.to_string(),
        fork: base.fork.to_string(),
        reason,
        merge,
        top: base.top,
        below: &base.below,
        behind: base
            .behind
            .iter()
            .map(|behind| Lacks {
                name: &behind.name,
                commits: behind.commits,
            })
            .collect(),
        finished: &base.finished,
    }
}

fn doubt_row<'a>(ambiguity: &'a Ambiguity, choices: &'a [Choice]) -> Doubted<'a> {
    let (doubt, name, merge) = match &ambiguity.doubt {
        Doubt::Source => ("source", None, None),
        Doubt::Merge(commit) => ("merge", None, Some(commit.to_string())),
        Doubt::Ref(name) => ("ref", Some(name.as_str()), None),
        Doubt::Order(branch) => ("order", Some(branch.as_str()), None),
        Doubt::Finished(branch) => ("finished", Some(branch.as_str()), None),
    };
    Doubted {
        doubt,
        name,
        merge,
        candidates: ambiguity
            .candidates
            .iter()
            .map(|candidate| Proposed {
                name: &candidate.name,
                refname: &candidate.refname,
                fork: candidate.fork.map(|fork| fork.to_string()),
            })
            .collect(),
        settle: choices
            .iter()
            .map(|choice| Settling {
                branch: &choice.branch,
                base: &choice.base,
                command: &choice.command,
            })
            .collect(),
    }
}

fn note_row(note: &Note) -> Noted<'_> {
    let by = |by: &Setting| match by {
        Setting::Config => "config",
        Setting::Caller => "caller",
    };
    match note {
        Note::ExplicitGone { name, by: who } => Noted {
            note: "explicit-gone",
            name: Some(name),
            by: Some(by(who)),
            ..Noted::default()
        },
        Note::ExplicitItself { name, by: who } => Noted {
            note: "explicit-itself",
            name: Some(name),
            by: Some(by(who)),
            ..Noted::default()
        },
        Note::SourceGone { name } => Noted {
            note: "source-gone",
            name: Some(name),
            ..Noted::default()
        },
        Note::MergedGone { name, commit } => Noted {
            note: "merged-gone",
            name: name.as_deref(),
            merge: Some(commit.to_string()),
            ..Noted::default()
        },
        Note::NoCommonHistory { name } => Noted {
            note: "no-common-history",
            name: name.as_deref(),
            ..Noted::default()
        },
        Note::Cycle(path) => Noted {
            note: "cycle",
            path,
            ..Noted::default()
        },
    }
}
