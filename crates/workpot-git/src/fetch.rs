//! Brings the remote-tracking branches up to date.

use crate::Result;
use crate::branches::{REMOTES, remotes};
use crate::repo::Repo;
use crate::unattended::{
    Patience, expect_nobody, printable, run_interactive, run_within, use_ssh_batch_mode,
};
use std::process::{Command, Stdio};

/// Who can answer when git or `ssh` asks for a passphrase or a password.
#[derive(Clone, Copy)]
pub enum Asking<'a> {
    /// A user at the terminal. Git prints there too.
    User,
    /// Nobody: a question fails the fetch, and so does running out of patience.
    Nobody(Patience<'a>),
}

/// A remote that was not fetched. Its last known refs stay.
#[derive(Debug, Clone)]
pub struct Unfetched {
    pub remote: String,
    /// Safe to print.
    pub reason: String,
}

/// Fetch every remote and prune what is gone there. Local tags stay.
///
/// A remote that cannot be fetched is returned, not an error.
///
/// # Errors
///
/// When the remotes of the repository cannot be read.
pub fn fetch_all(repo: &Repo, asking: Asking<'_>) -> Result<Vec<Unfetched>> {
    let refspecs = repo.config(r"^remote\..*\.fetch$")?;
    let mut unfetched = Vec::new();
    for remote in remotes(repo)? {
        let failed = refusal(&refspecs, &remote).or_else(|| fetch(repo, &remote, asking));
        if let Some(reason) = failed {
            unfetched.push(Unfetched { remote, reason });
        }
    }
    Ok(unfetched)
}

/// Why a remote must not be fetched, if its configured refspecs say so.
fn refusal(refspecs: &[(String, String)], remote: &str) -> Option<String> {
    let key = format!("remote.{remote}.fetch");
    let mut own = refspecs.iter().filter(|(name, _)| *name == key);
    let (_, refspec) = own.find(|(_, refspec)| writes_outside_remotes(refspec))?;
    Some(format!(
        "not fetched: its refspec {} could overwrite or prune local refs",
        printable(refspec)
    ))
}

/// A mirror has such a refspec: pruning it would delete local branches or tags.
fn writes_outside_remotes(refspec: &str) -> bool {
    !refspec.starts_with('^')
        && refspec
            .split_once(':')
            .is_some_and(|(_, to)| !to.is_empty() && !to.starts_with(REMOTES))
}

/// Why it failed, if it did.
fn fetch(repo: &Repo, remote: &str, asking: Asking<'_>) -> Option<String> {
    match asking {
        Asking::User => fetch_for_user(repo, remote),
        Asking::Nobody(patience) => fetch_for_nobody(repo, remote, patience),
    }
}

fn fetch_for_user(repo: &Repo, remote: &str) -> Option<String> {
    let mut command = repo.git_for_the_user();
    add_fetch_args(&mut command, remote);
    command.stdout(Stdio::null());
    match run_interactive(command) {
        Ok(status) if status.success() => None,
        Ok(status) => Some(format!("git fetch failed: {status}")),
        Err(e) => Some(format!("cannot run git fetch: {e}")),
    }
}

fn fetch_for_nobody(repo: &Repo, remote: &str, patience: Patience<'_>) -> Option<String> {
    let mut command = repo.git();
    add_fetch_args(&mut command, remote);
    expect_nobody(&mut command);
    use_ssh_batch_mode(&mut command, Some(repo.git_dir()));
    match run_within(command, patience) {
        Ok(finished) if finished.status.success() => None,
        Ok(finished) => Some(finished.printed),
        Err(e) => Some(format!("git fetch: {e}")),
    }
}

fn add_fetch_args(command: &mut Command, remote: &str) {
    // Without `--no-prune-tags`, `fetch.pruneTags` deletes tags that were never pushed.
    command.args([
        "fetch",
        "--quiet",
        "--prune",
        "--no-prune-tags",
        "--no-recurse-submodules",
        "--",
        remote,
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_refspecs_into_remote_tracking_branches_are_fetched() {
        for refspec in [
            "+refs/heads/*:refs/remotes/origin/*",
            "^refs/heads/private/*",
            "refs/heads/main",
        ] {
            assert!(!writes_outside_remotes(refspec), "{refspec}");
        }
        for refspec in [
            "+refs/*:refs/*",
            "+refs/heads/*:refs/heads/*",
            "refs/tags/*:refs/tags/*",
        ] {
            assert!(writes_outside_remotes(refspec), "{refspec}");
        }
    }
}
