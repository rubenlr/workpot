use std::io;

pub type Result<T> = std::result::Result<T, Error>;

/// Why a repository cannot be judged. A message names what fixes it, if something does.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("git {found} is too old: version {needed} or newer is needed")]
    GitTooOld { found: String, needed: String },
    #[error("cannot run git: {0}")]
    Run(#[from] io::Error),
    /// What git itself said, safe to print.
    #[error("{0}")]
    Git(String),
    #[error("cannot read the repository: {0}")]
    Read(#[from] git2::Error),
    #[error(
        "this is a shallow clone, so it cannot be known what has landed; run `git fetch --unshallow`"
    )]
    Shallow,
    #[error("this repository has no remote; add one with `git remote add origin <url>`")]
    NoRemote,
    #[error(
        "no branch on a remote is known as the place where work lands; run `git remote set-head <remote> --auto`, or name one with `git config --add workpot-git.target <branch>`"
    )]
    NoTarget,
    #[error("this repository has no work tree")]
    NoWorkTree,
    #[error("HEAD is detached; switch to a branch first, with `git switch <branch>`")]
    DetachedHead,
    #[error("the branch has no commits yet")]
    Unborn,
    #[error(
        "git does not know who you are; set it with `git config user.name <name>` and `git config user.email <address>`"
    )]
    NoIdentity,
    #[error("{0:?} names no commit of this repository")]
    UnknownRevision(String),
    #[error("cannot use the pattern {pattern:?}: {reason}")]
    Pattern { pattern: String, reason: String },
}
