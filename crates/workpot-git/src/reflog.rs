//! What a reflog says about how a branch got where it is.

use crate::Result;
use crate::repo::Repo;
use git2::Oid;

/// One change of a ref.
#[derive(Debug, Clone)]
pub struct Entry {
    pub old: Oid,
    pub new: Oid,
    /// When it happened, in seconds since 1970.
    pub time: i64,
    pub message: String,
}

impl Entry {
    /// Whether this change made a commit on the branch. A fast-forward does not.
    #[must_use]
    pub fn made_commit(&self) -> bool {
        // Git cuts the space off a line that has nothing after it, as for an empty message.
        let parts = self.message.split_once(": ");
        let parts = parts.or_else(|| Some((self.message.strip_suffix(':')?, "")));
        let Some((action, result)) = parts else {
            return false;
        };
        match action.split(' ').next().unwrap_or_default() {
            "commit" => true,
            "cherry-pick" | "revert" | "am" => !result.starts_with("fast-forward"),
            "merge" | "pull" => result.starts_with("Merge made by"),
            _ => false,
        }
    }

    /// Whether this change can have taken commits off the branch without carrying them over, as
    /// `git reset`, `git branch -f`, a forced fetch or push and `git update-ref` do. A rebase
    /// carries them over.
    #[must_use]
    pub fn can_drop_work(&self) -> bool {
        // Nothing was there before the branch was created.
        !self.old.is_zero() && self.old != self.new && !self.rebased()
    }

    /// Whether `git branch -c` made this branch here. What is older happened to the other one.
    #[must_use]
    pub fn copied(&self) -> bool {
        self.message.starts_with("Branch: copied ")
    }

    /// Whether `git commit --amend` replaced the old commit.
    pub(crate) fn amended(&self) -> bool {
        self.message.starts_with("commit (amend)")
    }

    /// Whether a rebase moved the branch here: its own one, or one with `--update-refs`.
    pub(crate) fn rebase_moved(&self) -> bool {
        self.rebased() || self.message == "rewritten during rebase"
    }

    /// What `git branch`, `git switch -c` and their like started the branch from, as they wrote it.
    pub(crate) fn created_from(&self) -> Option<&str> {
        self.message.strip_prefix("branch: Created from ")
    }

    /// Whether `git branch -f` or `git switch -C` pointed an existing branch somewhere else.
    pub(crate) fn reset_to(&self) -> bool {
        self.message.starts_with("branch: Reset to ")
    }

    fn rebased(&self) -> bool {
        // `git pull --rebase` names its own arguments: `pull -q --rebase (finish): ...`.
        self.message.starts_with("rebase")
            || (self.message.starts_with("pull") && self.message.contains(" (finish): "))
    }
}

/// The message of the change with which `catchup` moves a branch back to where it started.
pub(crate) const UNDONE: &str = "catchup: back to the start";

/// The reflog of a ref, newest first. Empty when there is none. What `catchup` did and took back
/// again is left out: it must not count as work of the branch, or as commits that it once had.
///
/// # Errors
///
/// When it cannot be read.
pub fn entries(repo: &Repo, refname: &str) -> Result<Vec<Entry>> {
    let log = repo.history().reflog(refname)?;
    let all = log.iter().map(|entry| Entry {
        old: entry.id_old(),
        new: entry.id_new(),
        time: entry.committer().when().seconds(),
        message: String::from_utf8_lossy(entry.message_bytes().unwrap_or_default()).into_owned(),
    });
    Ok(without_undone(all))
}

/// Newest first: after [`UNDONE`], which went back to a commit, everything down to the change
/// that left that commit is what was taken back.
fn without_undone(entries: impl Iterator<Item = Entry>) -> Vec<Entry> {
    let mut back_to = None;
    entries
        .filter(|entry| match back_to {
            Some(start) => {
                if entry.old == start {
                    back_to = None;
                }
                false
            }
            None if entry.message == UNDONE => {
                back_to = Some(entry.new);
                false
            }
            None => true,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fast_forward_and_a_move_are_no_commits() {
        let entry = |message: &str| Entry {
            old: Oid::ZERO_SHA1,
            new: Oid::ZERO_SHA1,
            time: 0,
            message: message.to_string(),
        };
        for message in [
            "commit: add a",
            // A commit with an empty message.
            "commit:",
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
    }

    #[test]
    fn only_a_move_that_is_no_rebase_can_drop_work() {
        let moved = |message: &str| Entry {
            old: Oid::from_bytes(&[1; 20]).expect("oid"),
            new: Oid::from_bytes(&[2; 20]).expect("oid"),
            time: 0,
            message: message.to_string(),
        };
        for message in [
            "reset: moving to HEAD~1",
            "branch: Reset to main",
            "fetch . +main:a: forced-update",
            "push",
            "update by push",
            "",
        ] {
            assert!(moved(message).can_drop_work(), "{message}");
        }
        for message in [
            "rebase (finish): refs/heads/a onto 123",
            "rebase -i (finish): refs/heads/a onto 123",
            "rebase finished: refs/heads/a onto 123",
            "pull --rebase (finish): refs/heads/a onto 123",
            "pull -q (finish): refs/heads/a onto 123",
        ] {
            assert!(!moved(message).can_drop_work(), "{message}");
        }
        let created = Entry {
            old: Oid::ZERO_SHA1,
            ..moved("branch: Created from main")
        };
        assert!(!created.can_drop_work());
    }
}
