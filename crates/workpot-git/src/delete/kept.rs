//! Why a finished branch stays.

use crate::Oid;
use crate::unattended::{printable_line, shown_name};
use std::fmt;
use std::path::PathBuf;

/// Who is built on a finished branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Builder {
    Branch(String),
    /// The path of a worktree.
    DetachedHead(PathBuf),
}

/// Why a branch stays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// Its label does not say that it is finished.
    NotFinished,
    /// A worktree has it checked out. A prunable one is gone from disk.
    CheckedOut { at: PathBuf, prunable: bool },
    /// It is what `HEAD` of a bare repository names.
    BareHead,
    /// Open work is built on it and does not have it as it landed in `target`.
    BuiltOn {
        builders: Vec<Builder>,
        target: String,
    },
    /// It is not at the commit that was checked. `None` when it is gone.
    Moved { now: Option<Oid> },
    /// Git did not delete it, and this is what it said, safe to print.
    Refused(String),
}

impl fmt::Display for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFinished => f.write_str("nothing proves that its work landed"),
            Self::CheckedOut { at, prunable } => {
                let at = printable_line(&at.to_string_lossy());
                if *prunable {
                    write!(
                        f,
                        "it is checked out in {at}, which is gone; run `git worktree prune` first"
                    )
                } else {
                    write!(
                        f,
                        "it is checked out in {at}; switch to another branch there first"
                    )
                }
            }
            Self::BareHead => f.write_str("HEAD of this bare repository names it"),
            Self::BuiltOn { builders, target } => {
                let builders: Vec<String> = builders.iter().map(Builder::shown).collect();
                write!(
                    f,
                    "{} built on its commits and without the work as it landed; merge or rebase onto {} there first",
                    builders.join(", "),
                    printable_line(target)
                )
            }
            Self::Moved { now: Some(now) } => write!(f, "it moved to {now} since it was checked"),
            Self::Moved { now: None } => f.write_str("it is gone already"),
            Self::Refused(said) => f.write_str(said),
        }
    }
}

impl Builder {
    fn shown(&self) -> String {
        match self {
            Self::Branch(name) => format!("the branch {} is", shown_name(name)),
            Self::DetachedHead(at) => format!(
                "the detached HEAD in {} is",
                printable_line(&at.to_string_lossy())
            ),
        }
    }
}
