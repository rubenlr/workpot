//! What the git commands share. The binaries parse arguments, ask and print; `workpot-git`
//! decides.

pub mod doubts;
pub mod interrupt;

use serde::Serialize;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::Duration;
use workpot_git::Oid;
use workpot_git::fetch::{Asking, Unfetched, fetch_all};
use workpot_git::repo::Repo;
use workpot_git::unattended::{Patience, printable, printable_line};

const SHORT_HASH: usize = 12;

/// For a fetch that no user waits for.
const FETCH_LIMIT: Duration = Duration::from_secs(120);

/// The exit code for a base that is not sure.
pub const AMBIGUOUS: u8 = 3;

/// The exit code when there is no base.
pub const NO_BASE: u8 = 4;

/// Fetch all remotes, and warn of each one that cannot be. Git can ask the user for something
/// when one is `at_terminal`.
///
/// # Errors
///
/// When the remotes cannot be listed or git cannot be run.
pub fn fetch(repo: &Repo, at_terminal: bool) -> anyhow::Result<Vec<Unfetched>> {
    let asking = if at_terminal {
        Asking::User
    } else {
        Asking::Nobody(Patience {
            limit: FETCH_LIMIT,
            wanted: &|| true,
        })
    };
    let unfetched = fetch_all(repo, asking)?;
    for failed in &unfetched {
        say(&format!(
            "warning: cannot fetch {}, so what is known of it may be old: {}",
            printable_line(&failed.remote),
            printable(&failed.reason)
        ));
    }
    Ok(unfetched)
}

/// The start of the hash of a commit, for a line that a user reads.
#[must_use]
pub fn short_hash(commit: Oid) -> String {
    format!("{:.SHORT_HASH$}", commit.to_string())
}

/// In the JSON output: something that could not be done or judged, and why.
#[derive(Serialize)]
pub struct Problem<'a> {
    pub name: &'a str,
    pub reason: String,
}

/// A line on stderr. Unlike `eprintln!`, it does not panic when stderr is closed: a run that has
/// deleted branches has to go on and tell of them.
pub fn say(line: &str) {
    if let Err(e) = writeln!(io::stderr().lock(), "{line}") {
        log::debug!("cannot write to stderr: {e}");
    }
}

/// Why a command stopped, on stderr.
pub fn say_error(error: &anyhow::Error) {
    say(&format!("error: {}", printable(&format!("{error:#}"))));
}

/// The folder of the repository. As git reads `-C`: each one starts from the one before.
#[must_use]
pub fn start_folder(folders: &[PathBuf]) -> PathBuf {
    folders
        .iter()
        .fold(PathBuf::from("."), |folder, next| folder.join(next))
}

/// One JSON document and a line break on stdout.
///
/// # Errors
///
/// When stdout cannot be written.
pub fn print_json(document: &impl Serialize) -> io::Result<()> {
    let out = &mut io::stdout().lock();
    serde_json::to_writer(&mut *out, document)?;
    writeln!(out)
}
