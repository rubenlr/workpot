//! The JSON output of `git base`.

use serde::Serialize;
use workpot_git::base::{
    Ambiguity, Answer, Base, Choice, Doubt, Found, Note, Reason, Setting, Status,
};
use workpot_git::unattended::printable_line;
use workpot_git_cli::Problem;

/// Of the JSON output.
const SCHEMA: u32 = 1;

/// Names are not changed, so that a script can use them. See `docs/git-commands.md`.
#[derive(Serialize)]
pub(crate) struct Report<'a> {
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
    adds: bool,
}

#[derive(Serialize, Default)]
struct Noted<'a> {
    note: &'static str,
    name: Option<&'a str>,
    by: Option<&'static str>,
    merge: Option<String>,
    path: &'a [String],
}

pub(crate) fn report<'a>(found: &'a Found, choices: &'a [Vec<Choice>]) -> Report<'a> {
    // A protected branch has no graph, so its lists are empty.
    let graph = match &found.answer {
        Answer::Bases(graph) => Some(graph),
        Answer::Protected => None,
    };
    Report {
        schema: SCHEMA,
        status: status_name(found.answer.status()),
        branch: found.branch.as_deref(),
        commit: found.tip.to_string(),
        bases: graph.iter().flat_map(|g| &g.bases).map(row).collect(),
        doubts: graph
            .iter()
            .flat_map(|g| &g.ambiguous)
            .zip(choices)
            .map(|(ambiguity, choices)| doubt_row(ambiguity, choices))
            .collect(),
        unordered: graph.map_or(&[], |g| &g.unordered),
        notes: graph.iter().flat_map(|g| &g.notes).map(note_row).collect(),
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

fn status_name(status: Status) -> &'static str {
    match status {
        Status::Found => "found",
        Status::Ambiguous => "ambiguous",
        Status::NoBase => "no-base",
        Status::Protected => "protected",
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
                adds: choice.adds,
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
