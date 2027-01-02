//! What a run or a dry run says: text, or JSON.

use serde::Serialize;
use std::io::{self, Write};
use std::path::Path;
use workpot_git::Oid;
use workpot_git::base::{Answer, Choice};
use workpot_git::catchup::{
    Failure, LeftOut, Note, Outcome, Place, Plan, Push, Pushed, Restored, Skip, Source, Step, Why,
};
use workpot_git::fetch::Unfetched;
use workpot_git::unattended::{printable, printable_line, shown_name};
use workpot_git_cli::doubts::{has_rest, say_rest};
use workpot_git_cli::{Problem, print_json, say, short_hash};

/// Of the JSON output.
pub(crate) const SCHEMA: u32 = 1;

pub(crate) struct Report<'a> {
    plan: &'a Plan,
    unfetched: &'a [Unfetched],
    /// `None` for a dry run.
    outcome: Option<&'a Outcome>,
    /// Of a branch that is not the current one: its worktree, when it has one.
    elsewhere: Option<Option<&'a Path>>,
    /// Whether the text for a terminal is coloured.
    color: bool,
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
            elsewhere: None,
            color: false,
        }
    }

    /// With colours in the text, not in the JSON.
    pub(crate) fn coloured(mut self, color: bool) -> Self {
        self.color = color;
        self
    }

    /// Of a branch that is worked on in `place`, so that a command in a message acts on it.
    pub(crate) fn worked_on(mut self, place: Option<&'a Place>) -> Self {
        self.elsewhere = match place {
            Some(Place::Worktree(folder)) => Some(Some(folder)),
            Some(Place::Temporary) => Some(None),
            Some(Place::Current) | None => None,
        };
        self
    }

    pub(crate) fn print(&self, json: bool) -> io::Result<()> {
        self.say_bases();
        let written = if json {
            print_json(&self.document())
        } else {
            self.write_text()
        };
        reader_may_leave(written)
    }

    /// The doubts and what else there is to say of the bases, on stderr.
    pub(crate) fn say_bases(&self) {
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

    pub(crate) fn write_text(&self) -> io::Result<()> {
        let out = &mut io::stdout().lock();
        let branch = self.branch();
        if let Some(skip) = &self.plan.skip {
            let message = self.skip_message(skip, self.color);
            return writeln!(out, "skipped {branch}: {message}");
        }
        match self.outcome {
            None => self.write_planned(out, &branch),
            Some(Outcome::Done { head, pushed }) => self.write_done(out, &branch, *head, pushed),
            Some(Outcome::Failed(failure)) => {
                let with = failure
                    .with
                    .as_deref()
                    .map(|with| {
                        let step = self.plan.steps.iter().find(|step| step.name == with);
                        let doing = match step {
                            Some(Step {
                                rebase: Some(_),
                                source: Source::Base,
                                ..
                            }) => "rebasing onto",
                            Some(Step {
                                rebase: Some(_), ..
                            }) => "updating from",
                            _ => "merging",
                        };
                        format!(" while {doing} {}", shown_name(with))
                    })
                    .unwrap_or_default();
                writeln!(
                    out,
                    "failed {branch}{with}: {}",
                    // It names files on lines of their own.
                    printable(&failure.why)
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
        for commit in self.left_out() {
            writeln!(out, "  left out {}", left_out(&commit))?;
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
        for commit in &self.plan.left_out {
            writeln!(out, "  would leave out {}", left_out(commit))?;
        }
        match &self.plan.push {
            Push::NotAsked => Ok(()),
            push @ (Push::To { .. } | Push::Lease { .. }) => writeln!(out, "  would {push}"),
            push => writeln!(out, "  {push}"),
        }
    }

    fn skip_message(&self, skip: &Skip, color: bool) -> String {
        match (skip, self.elsewhere, &self.plan.branch) {
            (Skip::Removed { .. }, Some(folder), Some(branch)) => {
                skip.message_elsewhere(branch, folder)
            }
            _ => skip.message_with(self.plan.suggest_rebase, color),
        }
    }

    /// What a rebase has left out, or for a dry run would: git says only when it runs which
    /// commits become empty.
    fn left_out(&self) -> Vec<LeftOut> {
        let mut all = self.plan.left_out.clone();
        all.extend(self.plan.emptied());
        all
    }

    /// Whether [`Self::say_bases`] has something to say.
    pub(crate) fn says_of_bases(&self) -> bool {
        let noted = |note: &Note| !matches!(note, Note::Contained { .. });
        let doubted = self.plan.found.as_ref().is_some_and(|found| {
            !found.unjudged.is_empty()
                || matches!(&found.answer, Answer::Bases(graph) if has_rest(found, graph))
        });
        doubted || self.plan.notes.iter().any(noted)
    }

    /// The document of one branch of `--all`, which was worked on in `worktree`.
    pub(crate) fn entry(&self, worktree: Option<String>, kept: Option<String>) -> Document<'_> {
        Document {
            schema: None,
            unfetched: None,
            worktree: Some(worktree),
            kept: Some(kept),
            ..self.document()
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
            schema: Some(SCHEMA),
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
                message: self.skip_message(skip, false),
            }),
            failure: failure.map(failed),
            push: Pushing {
                status: push,
                reason: push_reason,
                base: match &plan.push {
                    Push::TakenOffBelow { base, .. } => Some(base.clone()),
                    _ => None,
                },
            },
            left_out: plan.rebase.then(|| {
                // What did not happen has left nothing out.
                let all = match self.outcome {
                    None => plan.left_out.clone(),
                    Some(Outcome::Done { .. }) => self.left_out(),
                    Some(_) => Vec::new(),
                };
                all.into_iter().map(left_out_entry).collect()
            }),
            settle: plan.choices.iter().flatten().map(settling).collect(),
            unfetched: Some(problems(self.unfetched)),
            worktree: None,
            kept: None,
        }
    }

    fn push_status(&self) -> (&'static str, Option<String>) {
        if self.plan.push == Push::NotAsked {
            return ("not-asked", None);
        }
        let why_not = || Some(self.plan.push.to_string());
        match (&self.plan.push, self.outcome) {
            (_, Some(Outcome::Stale(why))) => ("not-pushed", Some(why.clone())),
            (Push::To { .. } | Push::Lease { .. }, None) => ("planned", None),
            (Push::To { .. } | Push::Lease { .. }, Some(Outcome::Done { pushed, .. })) => {
                match pushed {
                    Pushed::Done => ("pushed", None),
                    Pushed::Failed(why) => ("failed", Some(why.clone())),
                    Pushed::Not => ("not-pushed", None),
                }
            }
            (Push::UpToDate { .. }, _) => ("up-to-date", None),
            (Push::To { .. } | Push::Lease { .. }, Some(Outcome::Failed(_))) => {
                ("not-pushed", None)
            }
            _ => ("not-pushed", why_not()),
        }
    }
}

/// A reader that has enough, such as `head -1`, is no error: the branches are changed by now.
pub(crate) fn reader_may_leave(written: io::Result<()>) -> io::Result<()> {
    written.or_else(|e| match e.kind() {
        io::ErrorKind::BrokenPipe => Ok(()),
        _ => Err(e),
    })
}

pub(crate) fn problems(unfetched: &[Unfetched]) -> Vec<Problem<'_>> {
    unfetched
        .iter()
        .map(|failed| Problem {
            name: &failed.remote,
            reason: printable(&failed.reason),
        })
        .collect()
}

fn planned(step: &Step) -> String {
    let how = how(step);
    let name = shown_name(&step.name);
    match (&step.rebase, step.source) {
        (Some(replay), Source::Upstream) => format!(
            "update from {name} by rebasing {}",
            counted(replay.commits.len())
        ),
        (Some(replay), Source::Base) => {
            format!("rebase onto {name} ({})", counted(replay.commits.len()))
        }
        (None, Source::Upstream) => format!("update from {name}{how}"),
        (None, Source::Base) => format!("merge {name}{how}"),
    }
}

fn done(step: &Step) -> String {
    let how = how(step);
    let name = shown_name(&step.name);
    match (&step.rebase, step.source) {
        (Some(replay), Source::Upstream) => format!(
            "updated from {name} by rebasing {}",
            counted(replay.commits.len())
        ),
        (Some(replay), Source::Base) => {
            format!("rebased onto {name} ({})", counted(replay.commits.len()))
        }
        (None, Source::Upstream) => format!("updated from {name}{how}"),
        (None, Source::Base) => format!("merged {name}{how}"),
    }
}

fn counted(commits: usize) -> String {
    let plural = if commits == 1 { "" } else { "s" };
    format!("{commits} commit{plural}")
}

fn left_out(commit: &LeftOut) -> String {
    format!(
        "{} {}: {}",
        short_hash(commit.commit),
        printable_line(&commit.subject),
        commit.why
    )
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

/// A key that only a rebase has is left out of the report of a merge.
fn absent<T>(value: &Option<T>) -> bool {
    value.is_none()
}

#[derive(Serialize)]
pub(crate) struct Document<'a> {
    /// Left out, with `unfetched`, of a branch of `--all`, as the document around it has both.
    #[serde(skip_serializing_if = "absent")]
    schema: Option<u32>,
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
    /// The commits of the branch that are not in the result, only with `--rebase`.
    #[serde(skip_serializing_if = "absent")]
    left_out: Option<Vec<LeftOutEntry>>,
    #[serde(skip_serializing_if = "absent")]
    unfetched: Option<Vec<Problem<'a>>>,
    /// Where the branch was worked on, only of a branch of `--all`.
    #[serde(skip_serializing_if = "absent")]
    worktree: Option<Option<String>>,
    /// A temporary worktree that was not removed, only of a branch of `--all`.
    #[serde(skip_serializing_if = "absent")]
    kept: Option<Option<String>>,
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
    /// What follows this commit is replayed, only for a rebase.
    #[serde(skip_serializing_if = "absent")]
    fork: Option<String>,
    #[serde(skip_serializing_if = "absent")]
    replay: Option<Vec<String>>,
}

#[derive(Serialize)]
struct LeftOutEntry {
    commit: String,
    subject: String,
    reason: &'static str,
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
    /// The branch below, when commits removed from its upstream hold the push back.
    #[serde(skip_serializing_if = "absent")]
    base: Option<String>,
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
        fork: step.rebase.as_ref().map(|replay| replay.fork.to_string()),
        replay: step
            .rebase
            .as_ref()
            .map(|replay| replay.commits.iter().map(ToString::to_string).collect()),
    }
}

fn left_out_entry(commit: LeftOut) -> LeftOutEntry {
    LeftOutEntry {
        commit: commit.commit.to_string(),
        subject: commit.subject,
        reason: match commit.why {
            Why::Finished => "finished-parent",
            Why::Rewritten => "rewritten-parent",
            Why::Empty => "empty",
        },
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
        Skip::Changed { .. } => "changed",
        Skip::Hidden(_) => "hidden-changes",
        Skip::Protected => "protected",
        Skip::NoBase => "no-base",
        Skip::Ambiguous => "ambiguous",
        Skip::Removed { .. } => "removed-upstream",
        Skip::Rewritten { .. } => "rewritten",
        Skip::Unrelated { .. } => "no-common-history",
        Skip::InTheWay(_) => "in-the-way",
        Skip::Conflict { .. } => "conflict",
        Skip::TargetCommits { .. } => "target-commits",
        Skip::NoReflog => "no-reflog",
        Skip::Elsewhere(_) => "checked-out-elsewhere",
        Skip::SeveralBases(_) => "several-bases",
        Skip::Merges(_) => "merge-commits",
        Skip::Uncertain { .. } => "uncertain-commits",
        Skip::WouldLose { .. } => "would-lose",
        Skip::NeedsLease { .. } => "needs-lease",
        Skip::BuiltOn(_) => "built-on-skipped",
        Skip::EachOthersBase(_) => "each-others-base",
        Skip::AtWork(_) => "still-at-work",
        Skip::Locked(_) => "locked-worktree",
        Skip::Missing(_) => "missing-worktree",
        Skip::Submodules => "submodules",
        Skip::Hooks(_) => "hooks-not-in-worktree",
        Skip::NoWorktree(_) => "no-worktree",
        Skip::Moved(_) => "moved",
        Skip::Unjudged(_) => "unjudged",
        Skip::Stopped => "stopped",
    }
}
