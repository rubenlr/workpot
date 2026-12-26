//! Workpot service: a versioned API on a Unix socket that only the user can open.
//!
//! [`serve`] runs the service, [`Client`] talks to it, [`protocol`] is what they agree on.

#![deny(clippy::disallowed_methods)]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod client;
mod config_watch;
mod connection;
mod connections;
mod error;
mod events;
mod lock;
mod methods;
mod mr_poller;
mod notify_user;
mod peer;
pub mod protocol;
pub mod report;
mod scheduler;
mod serve;
mod server;
mod shutdown;
mod socket;
mod turns;
mod watch;
mod wire;

pub use client::{Client, ClientError, EventStream};
pub use error::ServiceError;
pub use lock::{ServiceLock, check_owner};
pub use serve::{StopOutcome, WhenLocked, reset_database, serve, stop};
pub use server::{Limits, Server};
pub use shutdown::Shutdown;

/// Version of the running service, as reported by `service.hello`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
