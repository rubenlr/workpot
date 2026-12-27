//! What a reflog says about how a branch got where it is.

use crate::Result;
use crate::repo::Repo;
use git2::Oid;

/// One change of a ref.
#[derive(Debug, Clone)]
pub struct Entry {
    pub old: Oid,
    pub new: Oid,
    pub message: String,
}

impl Entry {
    /// Whether this change made a commit on the branch. A fast-forward does not.
    #[must_use]
    pub fn made_commit(&self) -> bool {
        let Some((action, result)) = self.message.split_once(": ") else {
            return false;
        };
        match action.split(' ').next().unwrap_or_default() {
            "commit" => true,
            "cherry-pick" | "revert" | "am" => !result.starts_with("fast-forward"),
            "merge" | "pull" => result.starts_with("Merge made by"),
            _ => false,
        }
    }

    /// Whether `git reset`, `git branch -f` or `git switch -C` moved the branch here.
    #[must_use]
    pub fn moved_by_hand(&self) -> bool {
        self.message.starts_with("reset: ") || self.message.starts_with("branch: Reset to ")
    }
}

/// The reflog of a ref, newest first. Empty when there is none.
///
/// # Errors
///
/// When it cannot be read.
pub fn entries(repo: &Repo, refname: &str) -> Result<Vec<Entry>> {
    let log = repo.history().reflog(refname)?;
    Ok(log
        .iter()
        .map(|entry| Entry {
            old: entry.id_old(),
            new: entry.id_new(),
            message: String::from_utf8_lossy(entry.message_bytes().unwrap_or_default())
                .into_owned(),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fast_forward_and_a_move_are_no_commits() {
        let entry = |message: &str| Entry {
            old: Oid::ZERO_SHA1,
            new: Oid::ZERO_SHA1,
            message: message.to_string(),
        };
        for message in [
            "commit: add a",
            "commit (initial): add a",
            "commit (amend): add a",
            "commit (merge): Merge branch 'a'",
            "cherry-pick: add a",
            "revert: Revert \"add a\"",
            "am: add a",
            "merge other: Merge made by the 'ort' strategy.",
            "pull: Merge made by the 'ort' strategy.",
        ] {
            assert!(entry(message).made_commit(), "{message}");
        }
        for message in [
            "merge main: Fast-forward",
            "pull: Fast-forward",
            "cherry-pick: fast-forward",
            "reset: moving to main",
            "branch: Created from main",
            "branch: Reset to main",
            "rebase (finish): refs/heads/a onto 123",
            "",
        ] {
            assert!(!entry(message).made_commit(), "{message}");
        }
        assert!(entry("reset: moving to HEAD~1").moved_by_hand());
        assert!(entry("branch: Reset to main").moved_by_hand());
        assert!(!entry("branch: Created from main").moved_by_hand());
    }
}
