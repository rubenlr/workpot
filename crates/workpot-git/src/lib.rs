//! Git helpers that other programs can use without Workpot. [`unattended`] runs commands where
//! nobody can answer a question.

#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

pub mod unattended;
