//! What `git base` and `git catchup` say on stderr of the bases: what could not be judged, the
//! notes, the doubts, and the commands that settle them.

use crate::{say, short_hash};
use std::collections::HashSet;
use workpot_git::base::{Choice, Doubt, Found, Graph, Note, Setting};
use workpot_git::unattended::{printable_line, shown_name};

#[must_use]
pub fn names(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().map(|name| shown_name(name)).collect();
    shown.join(", ")
}

/// Whether [`say_rest`] has something to say.
#[must_use]
pub fn has_rest(found: &Found, graph: &Graph) -> bool {
    !found.unjudged.is_empty()
        || !graph.notes.is_empty()
        || !graph.unordered.is_empty()
        || !graph.ambiguous.is_empty()
}

/// The branches that could not be judged, the notes, and the doubts with their commands.
pub fn say_rest(found: &Found, graph: &Graph, choices: &[Vec<Choice>]) {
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
    say_doubts(found, graph, choices);
}

fn say_doubts(found: &Found, graph: &Graph, choices: &[Vec<Choice>]) {
    // One command of the first doubt alone would leave the others open without saying so.
    let more = choices.iter().flatten().any(|choice| choice.adds);
    let set_heading = if more {
        "set the base with one of, and then add one for each further doubt:"
    } else {
        "set the base with one of:"
    };
    // Two doubts can have the same way out: it is printed once.
    let mut printed = HashSet::new();
    for (ambiguity, choices) in graph.ambiguous.iter().zip(choices) {
        say(&format!("ambiguous: {}", doubted(&ambiguity.doubt)));
        for candidate in &ambiguity.candidates {
            say(&format!("  candidate: {}", shown_name(&candidate.name)));
        }
        let (added, set): (Vec<&Choice>, Vec<&Choice>) = choices
            .iter()
            .filter(|choice| printed.insert(&choice.command))
            .partition(|choice| choice.adds);
        say_commands(set_heading, &set);
        say_commands("then, for this doubt too, add one of:", &added);
        if choices.is_empty() {
            say(&why_no_command(found, &ambiguity.doubt));
        }
    }
}

fn say_commands(heading: &str, choices: &[&Choice]) {
    if !choices.is_empty() {
        say(heading);
        for choice in choices {
            say(&format!("  {}", choice.command));
        }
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
        Doubt::Merge(commit) => format!("which branch was merged with {}", short_hash(*commit)),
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
                short_hash(*commit)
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
