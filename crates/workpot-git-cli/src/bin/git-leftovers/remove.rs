//! `--delete`: asks about each finished branch, deletes, and says what happened.

use crate::Args;
use std::io::{self, BufRead, IsTerminal, Write};
use workpot_git::delete::{Deleted, Deleter, Outcome};
use workpot_git::leftovers::{Leftover, Listing};
use workpot_git::unattended::{printable, printable_line, shown_name};
use workpot_git_cli::interrupt::Interrupts;
use workpot_git_cli::say;

/// What `--delete` did.
#[derive(Default)]
pub(crate) struct Removal {
    pub(crate) deleted: Vec<Deleted>,
    /// Finished branches that stayed for another reason than the answer of the user: names and
    /// reasons.
    pub(crate) kept: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Yes,
    No,
    All,
    Quit,
}

/// Delete the finished branches. `None` when there is nobody to ask, so that nothing is deleted.
pub(crate) fn delete(
    args: &Args,
    deleter: &Deleter<'_>,
    listing: &Listing,
) -> io::Result<Option<Removal>> {
    // With JSON the list is printed at the end, so there is nothing to answer from.
    let can_ask = !args.json && io::stdin().is_terminal() && io::stderr().is_terminal();
    if !args.yes && !can_ask {
        say("nothing deleted: without a terminal to ask on, or with --json, add -y");
        return Ok(None);
    }
    let interrupts = Interrupts::watch()?;
    let mut removal = Removal::default();
    let mut all = args.yes;
    let finished = listing
        .branches
        .iter()
        .filter(|branch| branch.label.is_finished());
    for branch in finished {
        if let Some(why) = why_kept(deleter, branch) {
            removal.keep(&branch.name, why);
            continue;
        }
        let answer = if all {
            Answer::Yes
        } else {
            ask(&mut io::stdin().lock(), &mut io::stderr(), branch)?
        };
        match answer {
            Answer::Yes => {}
            Answer::No => continue,
            Answer::All => all = true,
            Answer::Quit => break,
        }
        interrupts.held_back(|| removal.delete(deleter, branch, args.json))?;
    }
    Ok(Some(removal))
}

impl Removal {
    /// Delete the branch, and print it at once: the run may not reach its end. With `json`,
    /// stdout is for the report, so it goes to stderr.
    fn delete(&mut self, deleter: &Deleter<'_>, branch: &Leftover, json: bool) -> io::Result<()> {
        match deleter.delete(branch) {
            Ok(Outcome::Deleted(gone)) => {
                let told = told(&gone);
                if json {
                    say(&told);
                } else {
                    print(&told).inspect_err(|_| say(&told))?;
                }
                self.deleted.push(gone);
            }
            Ok(Outcome::Kept(why)) => self.keep(&branch.name, why.to_string()),
            Err(e) => self.keep(&branch.name, e.to_string()),
        }
        Ok(())
    }

    fn keep(&mut self, name: &str, reason: String) {
        let reason = printable(&reason);
        say(&format!("kept {}: {reason}", shown_name(name)));
        self.kept.push((name.to_string(), reason));
    }
}

fn print(line: &str) -> io::Result<()> {
    let out = &mut io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

/// Why the branch stays, before the user is asked about it.
fn why_kept(deleter: &Deleter<'_>, branch: &Leftover) -> Option<String> {
    match deleter.kept(branch) {
        Ok(why) => why.map(|why| why.to_string()),
        Err(e) => Some(e.to_string()),
    }
}

/// Ask until the answer is one. An empty line is no, and the end of the input is quit.
fn ask(input: &mut impl BufRead, prompt: &mut impl Write, branch: &Leftover) -> io::Result<Answer> {
    loop {
        write!(
            prompt,
            "delete {} ({})? [y/N/all/quit] ",
            shown_name(&branch.name),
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
        shown_name(&gone.name),
        gone.commit,
        gone.restore
    );
    if let Some(note) = &gone.note {
        text.push_str("\n  ");
        text.push_str(note);
    }
    text
}
