//! What has changed in the stored data, for whoever shows it or reacts to it.

use std::path::PathBuf;

/// One change, told once it is stored. Says what to read again, not what is new.
///
/// A new kind of data gets a variant of its own. The service then does not compile until it has
/// decided how to tell its clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Everything may be different: the catalog was replaced, or what has changed is not known.
    Catalog,
    Repo {
        path: PathBuf,
        change: RepoChange,
    },
    /// The configuration has other values, or its file can be used again.
    Config,
    /// The file of the configuration cannot be used, for another reason than before. The values
    /// from before stay in use.
    ConfigInvalid,
}

/// `Added` and `Removed` stand for everything about the repo, so nothing else comes with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RepoChange {
    Added,
    Removed,
    /// What [`RepoRecord`](super::RepoRecord) says, except when it was last refreshed.
    Record,
    /// Its branches: which there are, their commits, and which are hidden.
    Branches,
    /// Its worktrees and the branch in each.
    Worktrees,
}
