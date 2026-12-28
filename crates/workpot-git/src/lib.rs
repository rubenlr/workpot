//! Git helpers that other programs can use without Workpot.
//!
//! [`repo::Repo`] is the repository that a command works on. [`fetch`] brings its remotes up to
//! date, [`branches::Branches`] says where work lands and what must be kept,
//! [`landed::Checker`] proves that the work of a ref landed by a rebase or a squash,
//! [`leftovers::list`] labels the local branches, [`delete::Deleter`] deletes the finished ones,
//! [`base::Finder`] says what a ref is built on, and [`catchup`] brings a branch up to date with
//! its bases.
//! [`unattended`] runs commands where nobody can answer a question.

#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod error;
mod refs;
mod restore;
mod sandbox;
mod worktree;

pub mod base;
pub mod branches;
pub mod catchup;
pub mod delete;
pub mod fetch;
pub mod landed;
pub mod leftovers;
pub mod reflog;
pub mod repo;
pub mod unattended;

pub use error::{Error, Result};
pub use git2::Oid;
