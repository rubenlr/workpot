//! What [`super::Finder`] answers.

use crate::Oid;
use crate::branches::Skipped;

/// Who named an explicit base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    /// `branch.<name>.base` in the git config.
    Config,
    Caller,
}

/// What settled a tie between two targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TieBreak {
    CreatedFrom,
    DefaultBranch,
}

/// Why a parent is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kinship {
    /// The reflog says that R was created from it.
    CreatedFrom,
    /// R contains it, as it is or as it was before an amend or a rebase.
    Contained,
    /// Its work landed, and that of R did not.
    Finished,
}

/// Which rule gave the base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Explicit(Setting),
    /// The nearest target.
    Target,
    /// Several targets are equally near.
    Tie(TieBreak),
    Parent(Kinship),
}

#[derive(Debug, Clone)]
pub struct Base {
    /// The short name, such as `feature/parser` or `origin/main`.
    pub name: String,
    /// The full ref name. A local branch or a remote-tracking one.
    pub refname: String,
    pub tip: Oid,
    /// The last commit that R shares with its parent or with the base. What follows it is the work
    /// of R.
    pub fork: Oid,
    pub reason: Reason,
    /// Finished parents that were passed over, the nearest first. The reason is then that of the
    /// base of the last one.
    pub finished: Vec<String>,
}

/// A branch that could be the base.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub name: String,
    pub refname: String,
    /// The fork commit that it would give. `None` without a common history.
    pub fork: Option<Oid>,
}

#[derive(Debug, Clone)]
pub enum Answer {
    Base(Base),
    /// The rules cannot tell. Setting an explicit base settles it.
    Ambiguous(Vec<Candidate>),
    /// R is a protected branch: it has no base.
    Protected,
    /// The explicit base names no branch.
    ExplicitGone {
        name: String,
        by: Setting,
    },
    /// The explicit base is R itself.
    ExplicitItself {
        name: String,
        by: Setting,
    },
    /// Explicit bases of finished branches lead back to one that was passed already.
    Cycle(Vec<String>),
    /// No common history with the base.
    NoCommonHistory,
}

#[derive(Debug)]
pub struct Found {
    /// The name of R, when it is a local branch: the one that `branch.<name>.base` is for.
    pub branch: Option<String>,
    pub tip: Oid,
    pub answer: Answer,
    /// Branches that could not be judged. With one of them the answer is less certain.
    pub unjudged: Vec<Skipped>,
}
