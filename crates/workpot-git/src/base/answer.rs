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

/// Which rule gave a base.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Explicit(Setting),
    /// The source: the reflog says that R was created from it.
    CreatedFrom,
    /// The source: a parent that R contains, as it is or as it was before an amend or a rebase.
    Contained,
    /// The source: a parent whose work landed, while that of R did not.
    Finished,
    /// The source: the target that R left last.
    Target,
    /// The source: the default branch, because several targets are equally near.
    Tie,
    /// Merged into R with this merge commit, or with a fast-forward to this commit.
    Joined(Oid),
}

/// A base that lacks commits of one below it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Behind {
    /// The [`Base::name`] of the lower one.
    pub name: String,
    /// The commits of the lower one that the base lacks.
    pub commits: usize,
}

#[derive(Debug, Clone)]
pub struct Base {
    /// The short name, such as `feature/parser` or `origin/main`.
    pub name: String,
    /// The full ref name, which is what to merge. A local branch or a remote-tracking one.
    pub refname: String,
    pub tip: Oid,
    /// The last commit that R shares with this base. What follows it is the work of R.
    pub fork: Oid,
    pub reason: Reason,
    /// Finished branches that were passed over to get here, the nearest first.
    pub finished: Vec<String>,
    /// The tips of this base and of the finished branches, the ones that an amend or a rebase
    /// replaced too: the fork commit is found among what they share with R.
    pub tips: Vec<Oid>,
    /// The tips of finished branches, and those of this base that an amend or a rebase
    /// replaced: what they hold, the parent no longer needs R to keep.
    pub former_tips: Vec<Oid>,
    /// Those of [`Self::former_tips`] that an amend or a rebase replaced on this base itself.
    pub replaced_tips: Vec<Oid>,
    /// Below no other base of R. Only these are merged.
    pub top: bool,
    /// The [`Base::name`] of every base of R that is below this one.
    pub below: Vec<String>,
    pub behind: Vec<Behind>,
}

/// A branch that could be the base.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub name: String,
    pub refname: String,
    /// The fork commit that it would give. `None` without a common history.
    pub fork: Option<Oid>,
}

/// What the rules cannot tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doubt {
    /// Which branch R was created from.
    Source,
    /// Which branch was merged with this commit.
    Merge(Oid),
    /// Which ref is meant by this name: its remotes have diverged, or it fits several refs.
    Ref(String),
    /// Whether another base is below this branch: its own bases are not clear.
    Order(String),
    /// Whether this branch is finished: it could not be checked.
    Finished(String),
}

/// A doubt, and what it is between. Setting explicit bases settles it.
#[derive(Debug, Clone)]
pub struct Ambiguity {
    pub doubt: Doubt,
    pub candidates: Vec<Candidate>,
}

/// What else there is to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// An explicit base names no branch.
    ExplicitGone { name: String, by: Setting },
    /// An explicit base is R itself.
    ExplicitItself { name: String, by: Setting },
    /// The branch that R was created from no longer exists, and its work has not landed.
    SourceGone { name: String },
    /// A branch that was merged into R with `commit` no longer exists, and its work has not
    /// landed.
    MergedGone { name: Option<String>, commit: Oid },
    /// No common history with this base, or with any target.
    NoCommonHistory { name: Option<String> },
    /// Explicit bases of finished branches lead back to one that was passed already.
    Cycle(Vec<String>),
}

/// The bases of R and how they are built on each other.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    /// In the order in which they are merged.
    pub bases: Vec<Base>,
    /// Empty when the answer is sure.
    pub ambiguous: Vec<Ambiguity>,
    /// Branches that are each other's base, by [`Base::name`], R by its own name.
    pub unordered: Vec<Vec<String>>,
    pub notes: Vec<Note>,
}

impl Graph {
    /// The bases to merge, in their order.
    pub fn top(&self) -> impl Iterator<Item = &Base> {
        self.bases.iter().filter(|base| base.top)
    }

    /// Whether R must be left as it is: a base is ambiguous or missing, or the bases have no
    /// order.
    #[must_use]
    pub fn must_skip(&self) -> bool {
        !self.ambiguous.is_empty()
            || !self.unordered.is_empty()
            || self
                .notes
                .iter()
                .any(|note| !matches!(note, Note::SourceGone { .. } | Note::MergedGone { .. }))
    }
}

#[derive(Debug, Clone)]
pub enum Answer {
    /// R is a protected branch: it has no base.
    Protected,
    Bases(Graph),
}

/// What can be said of an answer as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Found,
    /// A base is in doubt or missing, or the bases have no order.
    Ambiguous,
    NoBase,
    Protected,
}

impl Answer {
    #[must_use]
    pub fn status(&self) -> Status {
        match self {
            Self::Protected => Status::Protected,
            Self::Bases(graph)
                if graph.bases.is_empty()
                    && graph.ambiguous.is_empty()
                    && graph.unordered.is_empty() =>
            {
                Status::NoBase
            }
            Self::Bases(graph) if graph.must_skip() => Status::Ambiguous,
            Self::Bases(_) => Status::Found,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Found {
    /// The name of R, when it is a local branch: the one that `branch.<name>.base` is for.
    pub branch: Option<String>,
    pub tip: Oid,
    pub answer: Answer,
    /// Branches that could not be judged. With one of them the answer is less certain.
    pub unjudged: Vec<Skipped>,
}
