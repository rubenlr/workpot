//! What a run or a dry run says: text, or JSON.

use serde::Serialize;
use std::io::{self, Write};
use workpot_git::Oid;
use workpot_git::base::{Answer, Choice};
use workpot_git::catchup::{
    Failure, Note, Outcome, Plan, Push, Pushed, Restored, Skip, Source, Step,
};
use workpot_git::fetch::Unfetched;
use workpot_git::unattended::{printable, printable_line, shown_name};
use workpot_git_cli::doubts::say_rest;
use workpot_git_cli::{Problem, print_json, say, short_hash};

/// Of the JSON output.
const SCHEMA: u32 = 1;

pub(crate) struct Report<'a> {
    plan: &'a Plan,
    unfetched: &'a [Unfetched],
    /// `None` for a dry run.
    outcome: Option<&'a Outcome>,
}

impl<'a> Report<'a> {
    pub(crate) fn new(
        plan: &'a Plan,
        unfetched: &'a [Unfetched],
        outcome: Option<&'a Outcome>,
    ) -> Self {
        Self {
            plan,
            unfetched,
            outcome,
        }
    }

    /// A reader that has enough, such as `head -1`, is no error: the branch is changed by now.
    pub(crate) fn print(&self, json: bool) -> io::Result<()> {
        self.say_bases();
        let written = if json {
            print_json(&self.document())
        } else {
            self.write_text()
        };
        written.or_else(|e| match e.kind() {
            io::ErrorKind::BrokenPipe => Ok(()),
            _ => Err(e),
        })
    }

    /// The doubts and what else there is to say of the bases, on stderr.
    fn say_bases(&self) {
        let Some(found) = &self.plan.found else {
            return;
        };
        if let Answer::Bases(graph) = &found.answer {
            say_rest(found, graph, &self.plan.choices);
        }
        for note in &self.plan.notes {
            // That nothing has to be done is no news.
            if !matches!(note, Note::Contained { .. }) {
                say(&format!("note: {note}"));
            }
        }
    }

    fn branch(&self) -> String {
        self.plan
            .branch
            .as_deref()
            .map_or_else(|| "the branch".to_string(), shown_name)
    }

    fn write_text(&self) -> io::Result<()> {
        let out = &mut io::stdout().lock();
        let branch = self.branch();
        if let Some(skip) = &self.plan.skip {
            return writeln!(out, "skipped {branch}: {skip}");
        }
        match self.outcome {
            None => self.write_planned(out, &branch),
            Some(Outcome::Done { head, pushed }) => self.write_done(out, &branch, *head, pushed),
            Some(Outcome::Failed(failure)) => {
                let with = failure
                    .with
                    .as_deref()
                    .map(|with| format!(" while merging {}", shown_name(with)))
                    .unwrap_or_default();
                writeln!(
                    out,
                    "failed {branch}{with}: {}",
                    printable_line(&failure.why)
                )?;
                write_restored(out, &failure.restored, self.plan)
            }
            Some(Outcome::Stale(why)) => {
                writeln!(out, "failed {branch}: {}", printable_line(why))?;
                writeln!(out, "  nothing was changed by this run")
            }
        }
    }

    fn write_done(
        &self,
        out: &mut impl Write,
        branch: &str,
        head: Oid,
        pushed: &Pushed,
    ) -> io::Result<()> {
        writeln!(out, "{branch}")?;
        for step in &self.plan.steps {
            writeln!(out, "  {}", done(step))?;
        }
        if self.plan.steps.is_empty() {
            write_up_to_date(out, head)?;
        }
        match pushed {
            Pushed::Done => writeln!(out, "  pushed"),
            Pushed::Failed(why) => writeln!(
                out,
                "  not pushed: {}; the local result stays",
                printable_line(why)
            ),
            Pushed::Not if self.plan.push != Push::NotAsked => {
                writeln!(out, "  {}", self.plan.push)
            }
            Pushed::Not => Ok(()),
        }
    }

    fn write_planned(&self, out: &mut impl Write, branch: &str) -> io::Result<()> {
        writeln!(out, "{branch}")?;
        for step in &self.plan.steps {
            writeln!(out, "  would {}", planned(step))?;
        }
        if self.plan.steps.is_empty() {
            write_up_to_date(out, self.plan.start)?;
        }
        match &self.plan.push {
            Push::NotAsked => Ok(()),
            push @ Push::To { .. } => writeln!(out, "  would {push}"),
            push => writeln!(out, "  {push}"),
        }
    }

    fn document(&self) -> Document<'_> {
        let plan = self.plan;
        let done = matches!(self.outcome, Some(Outcome::Done { .. }));
        let (status, head) = match (&plan.skip, self.outcome) {
            (Some(_), _) => ("skipped", plan.start),
            (None, None) => ("planned", plan.start),
            (None, Some(Outcome::Done { head, .. })) => ("done", *head),
            (None, Some(Outcome::Failed(_))) => ("failed", plan.start),
            (None, Some(Outcome::Stale(_))) => ("stale", plan.start),
        };
        let failure = match self.outcome {
            Some(Outcome::Failed(failure)) => Some(failure),
            _ => None,
        };
        let (push, push_reason) = self.push_status();
        Document {
            schema: SCHEMA,
            status,
            branch: plan.branch.as_deref(),
            start: plan.start.to_string(),
            head: match failure.map(|f| &f.restored) {
                // Where it is, is not known.
                Some(Restored::Left { .. }) => None,
                _ if status == "stale" => None,
                _ => Some(head.to_string()),
            },
            steps: plan.steps.iter().map(|step| merge(step, done)).collect(),
            notes: plan.notes.iter().map(noted).collect(),
            skipped: plan.skip.as_ref().map(|skip| Skipped {
                reason: reason(skip),
                message: skip.to_string(),
            }),
            failure: failure.map(failed),
            push: Pushing {
                status: push,
                reason: push_reason,
            },
            settle: plan.choices.iter().flatten().map(settling).collect(),
            unfetched: self
                .unfetched
                .iter()
                .map(|failed| Problem {
                    name: &failed.remote,
                    reason: printable(&failed.reason),
                })
                .collect(),
        }
    }

    fn push_status(&self) -> (&'static str, Option<String>) {
        if self.plan.push == Push::NotAsked {
            return ("not-asked", None);
        }
        let why_not = || Some(self.plan.push.to_string());
        match (&self.plan.push, self.outcome) {
            (_, Some(Outcome::Stale(why))) => ("not-pushed", Some(why.clone())),
            (Push::To { .. }, None) => ("planned", None),
            (Push::To { .. }, Some(Outcome::Done { pushed, .. })) => match pushed {
                Pushed::Done => ("pushed", None),
                Pushed::Failed(why) => ("failed", Some(why.clone())),
                Pushed::Not => ("not-pushed", None),
            },
            (Push::UpToDate { .. }, _) => ("up-to-date", None),
            (Push::To { .. }, Some(Outcome::Failed(_))) => ("not-pushed", None),
            _ => ("not-pushed", why_not()),
        }
    }
}

fn planned(step: &Step) -> String {
    let how = how(step);
    match step.source {
        Source::Upstream => format!("update from {}{how}", shown_name(&step.name)),
        Source::Base => format!("merge {}{how}", shown_name(&step.name)),
    }
}

fn done(step: &Step) -> String {
    let how = how(step);
    match step.source {
        Source::Upstream => format!("updated from {}{how}", shown_name(&step.name)),
        Source::Base => format!("merged {}{how}", shown_name(&step.name)),
    }
}

/// What a line of text adds for a step that makes no commit.
fn how(step: &Step) -> &'static str {
    if step.fast_forward {
        " (fast-forward)"
    } else {
        ""
    }
}

fn write_up_to_date(out: &mut impl Write, head: Oid) -> io::Result<()> {
    writeln!(out, "  up to date at {}", short_hash(head))
}

fn write_restored(out: &mut impl Write, restored: &Restored, plan: &Plan) -> io::Result<()> {
    match restored {
        Restored::AtStart { changed } => {
            writeln!(out, "  it is back at {}, where it started", plan.start)?;
            for path in changed {
                writeln!(
                    out,
                    "  changed, and left as it is: {}",
                    printable_line(&path.to_string_lossy())
                )?;
            }
            Ok(())
        }
        Restored::Left { why } => {
            writeln!(out, "  it could not be taken back: {}", printable_line(why))?;
            writeln!(
                out,
                "  it started at {}; look with `git status` before you go back there",
                plan.start
            )
        }
    }
}

#[derive(Serialize)]
struct Document<'a> {
    schema: u32,
    status: &'static str,
    branch: Option<&'a str>,
    start: String,
    head: Option<String>,
    steps: Vec<Merge<'a>>,
    notes: Vec<Noted<'a>>,
    skipped: Option<Skipped>,
    failure: Option<Failed<'a>>,
    push: Pushing,
    settle: Vec<Settling<'a>>,
    unfetched: Vec<Problem<'a>>,
}

#[derive(Serialize)]
struct Merge<'a> {
    source: &'static str,
    name: &'a str,
    #[serde(rename = "ref")]
    refname: &'a str,
    commit: String,
    fast_forward: bool,
    done: bool,
}

#[derive(Serialize)]
struct Noted<'a> {
    note: &'static str,
    name: &'a str,
    other: Option<&'a str>,
    commits: Option<usize>,
}

#[derive(Serialize)]
struct Skipped {
    reason: &'static str,
    message: String,
}

#[derive(Serialize)]
struct Failed<'a> {
    with: Option<&'a str>,
    message: &'a str,
    restored: bool,
    left: Option<&'a str>,
    changed: Vec<String>,
}

#[derive(Serialize)]
struct Pushing {
    status: &'static str,
    reason: Option<String>,
}

#[derive(Serialize)]
struct Settling<'a> {
    branch: &'a str,
    base: &'a str,
    command: &'a str,
    adds: bool,
}

fn merge(step: &Step, done: bool) -> Merge<'_> {
    Merge {
        source: match step.source {
            Source::Upstream => "upstream",
            Source::Base => "base",
        },
        name: &step.name,
        refname: &step.refname,
        commit: step.commit.to_string(),
        fast_forward: step.fast_forward,
        done,
    }
}

fn failed(failure: &Failure) -> Failed<'_> {
    let (left, changed) = match &failure.restored {
        Restored::Left { why } => (Some(why.as_str()), Vec::new()),
        Restored::AtStart { changed } => (
            None,
            changed
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        ),
    };
    Failed {
        with: failure.with.as_deref(),
        message: &failure.why,
        restored: left.is_none(),
        left,
        changed,
    }
}

fn noted(note: &Note) -> Noted<'_> {
    let (note, name, other, commits) = match note {
        Note::Contained { name } => ("contained", name, None, None),
        Note::Through { name, via } => ("through", name, Some(via.as_str()), None),
        Note::Behind {
            name,
            lower,
            commits,
        } => ("behind", name, Some(lower.as_str()), Some(*commits)),
    };
    Noted {
        note,
        name,
        other,
        commits,
    }
}

fn settling(choice: &Choice) -> Settling<'_> {
    Settling {
        branch: &choice.branch,
        base: &choice.base,
        command: &choice.command,
        adds: choice.adds,
    }
}

fn reason(skip: &Skip) -> &'static str {
    match skip {
        Skip::InProgress(_) => "in-progress",
        Skip::Changed(_) => "changed",
        Skip::Hidden(_) => "hidden-changes",
        Skip::Protected => "protected",
        Skip::NoBase => "no-base",
        Skip::Ambiguous => "ambiguous",
        Skip::Removed { .. } => "removed-upstream",
        Skip::Rewritten { .. } => "rewritten",
        Skip::Unrelated { .. } => "no-common-history",
        Skip::InTheWay(_) => "in-the-way",
        Skip::Conflict { .. } => "conflict",
    }
}
