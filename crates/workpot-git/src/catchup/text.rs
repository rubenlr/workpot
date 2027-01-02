//! What is said of a branch that is skipped, and of a push that does not happen.

use super::file_list::file_list;
use super::plan::{Note, Push, Skip};
use super::rebase::{Listed, Why};
use crate::restore::word;
use crate::unattended::{printable_line, shown_name};
use std::borrow::Cow;
use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

/// How far the files of a message are set in.
const INDENT: usize = 2;

/// How much of a commit id is shown.
const SHORT_ID: usize = 10;

/// Each commit on a line of its own: all of them are named.
fn commits(all: &[Listed]) -> String {
    all.iter()
        .map(|one| {
            format!(
                "\n  {} {}",
                &one.commit.to_string()[..SHORT_ID],
                printable_line(&one.subject)
            )
        })
        .collect()
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Finished => "of a parent that has landed",
            Self::Rewritten => "of a parent that was rewritten",
            Self::Empty => "the new base has the same change",
        })
    }
}

fn lossy(paths: &[PathBuf]) -> Vec<Cow<'_, str>> {
    paths.iter().map(|path| path.to_string_lossy()).collect()
}

fn files(paths: &[PathBuf]) -> String {
    file_list(&lossy(paths), None, INDENT, false)
}

/// What follows the advice of a conflict that a rebase may not have.
const OR_REBASE: &str = ", or try `git catchup --rebase`";

impl Skip {
    /// The message with what only the caller knows: whether to suggest a rebase, which a
    /// conflict can do, and whether to colour the totals of changed files.
    #[must_use]
    pub fn message_with(&self, suggest_rebase: bool, color: bool) -> String {
        std::fmt::from_fn(|f| self.write(f, suggest_rebase, color)).to_string()
    }

    /// The message for a branch that is not the current one, which has its worktree in
    /// `folder`, or none: a command that it prints must not act on the current branch.
    #[must_use]
    pub fn message_elsewhere(&self, branch: &str, folder: Option<&Path>) -> String {
        let Self::Removed { upstream, reset } = self else {
            return self.to_string();
        };
        let git = match folder {
            Some(folder) => format!("git -C {}", word(folder.as_os_str())),
            None => format!("git switch {} && git", word(OsStr::new(branch))),
        };
        std::fmt::from_fn(|f| removed(f, upstream, *reset, &git)).to_string()
    }
}

fn removed(f: &mut fmt::Formatter<'_>, upstream: &str, reset: bool, git: &str) -> fmt::Result {
    write!(
        f,
        "commits that it still has were removed from {}",
        shown_name(upstream)
    )?;
    if reset {
        let upstream = word(OsStr::new(upstream));
        write!(
            f,
            "; all its commits were there before, so `{git} reset --hard {upstream}` takes what is there now"
        )?;
    }
    Ok(())
}

impl fmt::Display for Skip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write(f, false, false)
    }
}

impl Skip {
    fn write(&self, f: &mut fmt::Formatter<'_>, suggest_rebase: bool, color: bool) -> fmt::Result {
        match self {
            Self::InProgress(what) => write!(f, "a {what} is in progress"),
            Self::Changed { paths, totals } => write!(
                f,
                "there are changes that are not committed; commit or stash them first:{}",
                file_list(&lossy(paths), totals.as_ref(), INDENT, color)
            ),
            Self::Hidden(paths) => write!(
                f,
                "git does not look at changes of some files; undo `git update-index --assume-unchanged` or `--skip-worktree` first:{}",
                files(paths)
            ),
            Self::Protected => f.write_str("it is protected"),
            Self::NoBase => f.write_str("it has no base"),
            Self::Ambiguous => f.write_str("its bases are not clear"),
            Self::Removed { upstream, reset } => removed(f, upstream, *reset, "git"),
            Self::Rewritten { upstream } => write!(
                f,
                "it was rewritten after it was pushed, and {} has new commits; bring the two together yourself",
                shown_name(upstream)
            ),
            Self::Unrelated { with } => {
                write!(f, "it has no common history with {}", shown_name(with))
            }
            Self::InTheWay(paths) => write!(
                f,
                "git would overwrite files that are not tracked; move them first:{}",
                files(paths)
            ),
            Self::Conflict {
                with,
                paths,
                finished,
            } => {
                let with = shown_name(with);
                write!(f, "merging {with} has conflicts")?;
                if finished.is_empty() {
                    f.write_str("; merge it yourself to resolve them")?;
                } else {
                    write!(f, "; {} has landed, so merge {with} by hand", branches(finished))?;
                }
                let or_rebase = if suggest_rebase { OR_REBASE } else { "" };
                write!(f, "{or_rebase}:{}", file_list(paths, None, INDENT, false))
            }
            Self::TargetCommits { upstream } => write!(
                f,
                "it has commits of a branch that work lands on, which {0} does not have, and {0} has new commits, so a rebase would copy them; merge with `git catchup` instead",
                shown_name(upstream)
            ),
            Self::NoReflog => f.write_str(
                "without reflogs it cannot be told which commits are its own; set core.logAllRefUpdates to true",
            ),
            Self::Elsewhere(folder) => write!(
                f,
                "another worktree has it checked out, or is rebasing it: {}",
                printable_line(&folder.to_string_lossy())
            ),
            Self::SeveralBases(names) => write!(
                f,
                "it has several bases, {}, and a rebase goes onto one only; merge them with `git catchup`",
                names
                    .iter()
                    .map(|name| shown_name(name))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Merges(merges) => write!(
                f,
                "it has merge commits that have not landed, which a rebase would flatten; merge with `git catchup` instead:{}",
                commits(merges)
            ),
            Self::Uncertain { commits: unsure, command } => write!(
                f,
                "its reflog does not show that these commits are its own:{}\n  if all of them are, rebase it yourself once: {command}",
                commits(unsure)
            ),
            Self::WouldLose { commits: lost, command } => write!(
                f,
                "the rebase would leave these commits out:{}\n  look at what belongs to it, then rebase it yourself, for example: {command}",
                commits(lost)
            ),
            Self::NeedsLease { upstream } => write!(
                f,
                "the rebase rewrites commits that {} has; add --force-with-lease to push them, or leave out --push",
                shown_name(upstream)
            ),
            Self::BuiltOn(below) => {
                let were = if below.len() == 1 { "which was" } else { "which were" };
                write!(f, "it is built on {}, {were} not caught up", branches(below))
            }
            Self::EachOthersBase(names) => write!(
                f,
                "{} are each other's base; set branch.<name>.base of one of them, without the other",
                branches(names)
            ),
            Self::AtWork(folder) => write!(
                f,
                "git that a killed run had started is still at work on it, in {}; run again when that has ended",
                printable_line(&folder.to_string_lossy())
            ),
            Self::Locked(folder) => write!(
                f,
                "its worktree is locked: {}",
                printable_line(&folder.to_string_lossy())
            ),
            Self::Missing(folder) => write!(
                f,
                "its worktree is missing: {}; `git worktree prune` forgets it",
                printable_line(&folder.to_string_lossy())
            ),
            Self::Submodules => f.write_str(
                "it needs a temporary worktree, which would not have the submodules; switch to it and run `git catchup`",
            ),
            Self::Hooks(folder) => write!(
                f,
                "it needs a temporary worktree, which would not have the hooks in {}; switch to it and run `git catchup`",
                printable_line(&folder.to_string_lossy())
            ),
            Self::NoWorktree(why) => write!(
                f,
                "no temporary worktree could be made for it: {}",
                printable_line(why)
            ),
            Self::Moved(name) => write!(
                f,
                "something else moved {} during the run",
                shown_name(name)
            ),
            Self::Unjudged(why) => write!(f, "it cannot be judged: {}", printable_line(why)),
            Self::Stopped => f.write_str("the run was stopped"),
        }
    }
}

fn branches(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|name| shown_name(name)).collect();
    names.join(", ")
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Contained { name } => write!(f, "it has all of {} already", shown_name(name)),
            Self::Through { name, via } => {
                write!(f, "{} arrives with {}", shown_name(name), shown_name(via))
            }
            Self::Behind {
                name,
                lower,
                commits,
            } => {
                let plural = if *commits == 1 { "" } else { "s" };
                write!(
                    f,
                    "{} is {commits} commit{plural} behind {}",
                    shown_name(name),
                    shown_name(lower)
                )
            }
        }
    }
}

impl fmt::Display for Push {
    /// Why nothing is pushed, or where it goes.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAsked => Ok(()),
            Self::To { remote } => write!(f, "push to {}", printable_line(remote)),
            Self::UpToDate { remote } => {
                write!(f, "nothing to push to {}", printable_line(remote))
            }
            Self::NoUpstream => f.write_str(
                "not pushed: it has no upstream of its own; `git push -u <remote> <branch>` sets one",
            ),
            Self::UpstreamGone => f.write_str("not pushed: its upstream was deleted"),
            Self::Skipped => f.write_str("not pushed: the branch is skipped"),
            Self::NotFetched => f.write_str("not pushed: nothing was fetched"),
            Self::FetchFailed { remote } => write!(
                f,
                "not pushed: {} could not be fetched",
                printable_line(remote)
            ),
            Self::NoReflog => f.write_str(
                "not pushed: without reflogs it cannot be seen whether commits were removed from the remote; set core.logAllRefUpdates to true",
            ),
            Self::Unknowable { remote, branch } => write!(
                f,
                "not pushed: it cannot be known whether commits were removed from the remote, as git saw its branch appear after they were made here; if none were, push by hand with `git push {} {}`",
                word(OsStr::new(remote)),
                word(OsStr::new(branch)),
            ),
            Self::Diverged { remote } => write!(
                f,
                "not pushed: {} has commits that the branch does not have",
                printable_line(remote)
            ),
            Self::Lease { remote } => write!(
                f,
                "push to {} with --force-with-lease",
                printable_line(remote)
            ),
            Self::NotRewritten { remote } => write!(
                f,
                "not pushed: {} has commits that the branch does not have, and its reflog shows no rebase that rewrote them; an amend or a reset is not forced",
                printable_line(remote)
            ),
            Self::TakenOff { remote } => write!(
                f,
                "not pushed: commits that the branch had were removed from {}, and a push could bring them back; look, then push by hand",
                printable_line(remote)
            ),
            Self::TakenOffBelow {
                base, upstream, ..
            } => write!(
                f,
                "not pushed: commits that were removed from {}, the upstream of {}, would be published with this branch; look, take them out of both, or push by hand",
                printable_line(upstream),
                shown_name(base)
            ),
            Self::Held { below } => write!(
                f,
                "not pushed: {}, which it is built on, was not pushed",
                shown_name(below)
            ),
        }
    }
}
