//! `git catchup --all`: what is said of each branch as it is done, and of the whole run.

use super::report::{Report, SCHEMA, problems, reader_may_leave};
use super::{Args, Fetched, remove_left, uninterrupted};
use serde::Serialize;
use serde_json::Value;
use std::io::{self, Write};
use std::process::ExitCode;
use workpot_git::catchup::{
    AllSession, Branch, Excluded, LeftAlone, Outcome, Place, Push, Pushed, removal_of_left_worktree,
};
use workpot_git::fetch::Unfetched;
use workpot_git::repo::Repo;
use workpot_git::unattended::{printable_line, shown_name};
use workpot_git_cli::{Problem, print_json, say};

pub(crate) fn run(args: &Args, repo: &Repo) -> anyhow::Result<ExitCode> {
    let session = AllSession::start(repo)?;
    let fetched = Fetched::new(args, repo)?;
    let branches = &fetched.branches;
    let request = fetched.request(args);
    let lease = args.rebase.then_some(args.force_with_lease);
    let mut said = Said::new(args.json, &fetched.unfetched, super::coloured(repo));
    if args.dry_run {
        if args.rebase {
            say(
                "note: whether a rebase has conflicts, and which commits become empty, is only known when git runs; what is built on a branch that then fails is skipped",
            );
        }
        let recorded = session.record(repo, branches, true)?;
        recorded.run(repo, branches, &request, lease, None, &mut |branch| {
            said.branch(branch);
        })?;
        return said.end(recorded.left_alone());
    }
    remove_left(repo);
    let recorded = session.record(repo, branches, false)?;
    uninterrupted(fetched.at_terminal, |runner| {
        recorded.run(
            repo,
            branches,
            &request,
            lease,
            Some(runner),
            &mut |branch| said.branch(branch),
        )?;
        said.end(recorded.left_alone())
    })?
}

/// What has been said, and what is left to say.
struct Said<'a> {
    json: bool,
    unfetched: &'a [Unfetched],
    /// The branches with nothing to tell of, which share a line.
    up_to_date: Vec<String>,
    documents: Vec<Value>,
    failed: bool,
    /// Why writing to stdout failed, the first time.
    broken: Option<io::Error>,
    color: bool,
}

impl<'a> Said<'a> {
    fn new(json: bool, unfetched: &'a [Unfetched], color: bool) -> Self {
        Self {
            json,
            color,
            unfetched,
            up_to_date: Vec::new(),
            documents: Vec::new(),
            failed: !unfetched.is_empty(),
            broken: None,
        }
    }

    /// The run goes on whatever can be written of it.
    fn branch(&mut self, branch: &Branch) {
        let report = Report::new(&branch.plan, self.unfetched, branch.outcome.as_ref())
            .coloured(self.color)
            .worked_on(branch.place.as_ref());
        self.failed |= failed(branch);
        if report.says_of_bases() {
            say(&format!("{}:", shown_name(&branch.name)));
            report.say_bases();
        }
        if let Some(folder) = &branch.kept {
            say(&format!(
                "warning: the temporary worktree of {} is kept, as it holds something: {}; look there, then remove it with `{}`",
                shown_name(&branch.name),
                printable_line(&folder.to_string_lossy()),
                removal_of_left_worktree(folder)
            ));
        }
        if self.json {
            match serde_json::to_value(report.entry(worked_in(branch), kept(branch))) {
                Ok(value) => self.documents.push(value),
                Err(e) => self.broken = self.broken.take().or(Some(e.into())),
            }
        } else if quiet(branch) {
            self.up_to_date.push(shown_name(&branch.name));
        } else {
            let written = report.write_text().and_then(|()| hint(branch));
            if let Err(e) = written {
                self.broken = self.broken.take().or(Some(e));
            }
        }
    }

    fn end(&mut self, left_alone: &[LeftAlone]) -> anyhow::Result<ExitCode> {
        let written = if self.json {
            print_json(&All {
                schema: SCHEMA,
                branches: &self.documents,
                left_alone: left_alone.iter().map(left).collect(),
                unfetched: problems(self.unfetched),
            })
        } else {
            self.write_rest(left_alone)
        };
        reader_may_leave(self.broken.take().map_or(written, Err))?;
        Ok(if self.failed {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        })
    }

    fn write_rest(&self, left_alone: &[LeftAlone]) -> io::Result<()> {
        let out = &mut io::stdout().lock();
        if !self.up_to_date.is_empty() {
            writeln!(out, "up to date: {}", self.up_to_date.join(", "))?;
        }
        if !left_alone.is_empty() {
            let left: Vec<String> = left_alone
                .iter()
                .map(|one| format!("{} ({})", shown_name(&one.name), why(one.why).1))
                .collect();
            writeln!(out, "left out: {}", left.join(", "))?;
        }
        Ok(())
    }
}

/// Whether the branch was skipped, or something of it failed or was not possible.
fn failed(branch: &Branch) -> bool {
    let incomplete = branch.outcome.as_ref().is_some_and(Outcome::incomplete);
    incomplete || branch.plan.skip.is_some() || branch.plan.push.refused()
}

/// Nothing was, or would be, done, and nothing is wrong.
fn quiet(branch: &Branch) -> bool {
    !failed(branch)
        && branch.plan.steps.is_empty()
        && matches!(branch.plan.push, Push::NotAsked | Push::UpToDate { .. })
}

/// What a temporary worktree can have to do with a failure.
fn hint(branch: &Branch) -> io::Result<()> {
    let failed = match &branch.outcome {
        // The user stopped it: no hook is to blame.
        Some(Outcome::Failed(failure)) => failure.why != "stopped",
        Some(Outcome::Done {
            pushed: Pushed::Failed(_),
            ..
        }) => true,
        _ => false,
    };
    if failed && branch.place == Some(Place::Temporary) {
        writeln!(
            io::stdout(),
            "  it ran in a temporary worktree, which has only the tracked files; to see what a hook misses, switch to the branch and run `git catchup`"
        )?;
    }
    Ok(())
}

/// The temporary worktree that was not removed, for JSON.
fn kept(branch: &Branch) -> Option<String> {
    let folder = branch.kept.as_ref()?;
    Some(folder.to_string_lossy().into_owned())
}

/// Where the branch was worked on, for JSON.
fn worked_in(branch: &Branch) -> Option<String> {
    Some(match branch.place.as_ref()? {
        Place::Current => "current".to_string(),
        Place::Temporary => "temporary".to_string(),
        Place::Worktree(folder) => folder.to_string_lossy().into_owned(),
    })
}

/// The reason for JSON, and in words.
fn why(why: Excluded) -> (&'static str, &'static str) {
    match why {
        Excluded::Protected => ("protected", "protected"),
        Excluded::Finished => ("finished", "finished"),
        Excluded::NoWork => ("no-unlanded-commits", "nothing that has not landed"),
        Excluded::Others => ("other-authors", "only commits of others"),
    }
}

#[derive(Serialize)]
struct All<'a> {
    schema: u32,
    branches: &'a [Value],
    left_alone: Vec<Left<'a>>,
    unfetched: Vec<Problem<'a>>,
}

#[derive(Serialize)]
struct Left<'a> {
    name: &'a str,
    reason: &'static str,
}

fn left(one: &LeftAlone) -> Left<'_> {
    Left {
        name: &one.name,
        reason: why(one.why).0,
    }
}
