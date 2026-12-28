//! What is said of a branch that is left alone, and of a push that does not happen.

use super::plan::{Note, Push, Skip};
use crate::restore::word;
use crate::unattended::{printable_line, shown_name};
use std::ffi::OsStr;
use std::fmt;
use std::path::PathBuf;

/// How many paths are named before the rest is only counted.
const NAMED: usize = 3;

fn listed<T: AsRef<str>>(all: &[T]) -> String {
    let named: Vec<String> = all
        .iter()
        .take(NAMED)
        .map(|one| printable_line(one.as_ref()))
        .collect();
    let more = all.len() - named.len();
    if more == 0 {
        named.join(", ")
    } else {
        format!("{} and {more} more", named.join(", "))
    }
}

fn files(paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths.iter().map(|path| path.to_string_lossy()).collect();
    listed(&paths)
}

impl fmt::Display for Skip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InProgress(what) => write!(f, "a {what} is in progress"),
            Self::Changed(paths) => write!(
                f,
                "there are changes that are not committed: {}; commit or stash them first",
                files(paths)
            ),
            Self::Hidden(paths) => write!(
                f,
                "git does not look at changes of {}; undo `git update-index --assume-unchanged` or `--skip-worktree` first",
                files(paths)
            ),
            Self::Protected => f.write_str("it is protected"),
            Self::NoBase => f.write_str("it has no base"),
            Self::Ambiguous => f.write_str("its bases are not clear"),
            Self::Removed { upstream, reset } => {
                write!(
                    f,
                    "commits that it still has were removed from {}",
                    shown_name(upstream)
                )?;
                if *reset {
                    let upstream = word(OsStr::new(upstream));
                    write!(
                        f,
                        "; all its commits were there before, so `git reset --hard {upstream}` takes what is there now"
                    )?;
                }
                Ok(())
            }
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
                "git would overwrite files that are not tracked: {}; move them first",
                files(paths)
            ),
            Self::Conflict {
                with,
                paths,
                finished,
            } => {
                write!(
                    f,
                    "merging {} has conflicts in {}",
                    shown_name(with),
                    listed(paths)
                )?;
                if finished.is_empty() {
                    f.write_str("; merge it yourself to resolve them")
                } else {
                    let finished: Vec<String> =
                        finished.iter().map(|name| shown_name(name)).collect();
                    write!(
                        f,
                        "; {} has landed, so merge {} by hand",
                        finished.join(", "),
                        shown_name(with)
                    )
                }
            }
        }
    }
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
        }
    }
}
