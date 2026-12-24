//! One change at a time to a repo on disk: git leaves a mess when, for example, a fetch replaces
//! `FETCH_HEAD` in the middle of a pull.

use crate::infra::git::resolve_git_common_dir;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Repos that somebody in this process works on.
static BUSY: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());
static FREED: Condvar = Condvar::new();

/// How often whoever waits asks whether that is still wanted.
const ASK_AGAIN: Duration = Duration::from_millis(100);

/// The right to change one repo with all its worktrees. Ends when dropped.
///
/// Whoever changes a single repo takes it, that is: pulls, pushes, switches branches or converts.
/// A sync takes it for each repo that it fetches or deletes, so do not start one while holding it.
/// Take it before a lock of the database or the configuration, and never two at a time.
#[must_use = "the turn ends when this is dropped"]
pub struct RepoTurn {
    keys: Vec<PathBuf>,
}

impl RepoTurn {
    pub fn wait(repo: &Path) -> Self {
        loop {
            if let Some(turn) = Self::wait_while(repo, &|| true) {
                return turn;
            }
        }
    }

    /// `None` when it is not `wanted` any more before or when the turn comes.
    pub fn wait_while(repo: &Path, wanted: &dyn Fn() -> bool) -> Option<Self> {
        let keys = keys_of(repo);
        let mut busy = lock();
        while keys.iter().any(|key| busy.contains(key)) {
            if !wanted() {
                return None;
            }
            (busy, _) = FREED
                .wait_timeout(busy, ASK_AGAIN)
                .unwrap_or_else(PoisonError::into_inner);
        }
        if !wanted() {
            return None;
        }
        busy.extend(keys.iter().cloned());
        Some(Self { keys })
    }
}

impl Drop for RepoTurn {
    fn drop(&mut self) {
        let mut busy = lock();
        for key in &self.keys {
            busy.remove(key);
        }
        FREED.notify_all();
    }
}

fn lock() -> MutexGuard<'static, BTreeSet<PathBuf>> {
    BUSY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The folder, which stays the same while a conversion has moved the repo away, and the git
/// directory, which all worktrees share.
fn keys_of(repo: &Path) -> Vec<PathBuf> {
    let folder = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    let mut keys = vec![folder];
    // Fails for a folder that is missing or broken; git then says so to whoever has the turn.
    if let Ok(shared) = resolve_git_common_dir(repo)
        && shared != keys[0]
    {
        keys.push(shared);
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Repository;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;

    fn is_free(repo: &Path) -> bool {
        // Asked a second time only after it had to wait.
        let asked = AtomicBool::new(false);
        let once = || !asked.swap(true, Ordering::Relaxed);
        let keys = keys_of(repo);
        let busy = keys.iter().any(|key| lock().contains(key));
        assert_eq!(RepoTurn::wait_while(repo, &once).is_none(), busy);
        !busy
    }

    #[test]
    fn worktrees_share_a_turn_and_other_repos_have_their_own() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (main, other) = (dir.path().join("main"), dir.path().join("other"));
        let repo = Repository::init(&main).expect("init");
        Repository::init(&other).expect("init");
        let signature = git2::Signature::now("test", "test@example.com").expect("signature");
        let tree = repo.index().and_then(|mut i| i.write_tree()).expect("tree");
        let tree = repo.find_tree(tree).expect("tree");
        repo.commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
            .expect("commit");
        let linked = dir.path().join("linked");
        repo.worktree("linked", &linked, None).expect("worktree");

        let turn = RepoTurn::wait(&linked);
        assert!(!is_free(&main));
        assert!(!is_free(&linked));
        assert!(is_free(&other));

        drop(turn);
        assert!(is_free(&main));
    }

    #[test]
    fn turn_covers_a_folder_that_is_moved_away_meanwhile() {
        let dir = tempfile::tempdir().expect("tempdir");
        let folder = dir.path().canonicalize().expect("path").join("sample");
        Repository::init(&folder).expect("init");

        let turn = RepoTurn::wait(&folder);
        std::fs::rename(&folder, dir.path().join("moved")).expect("rename");
        assert!(!is_free(&folder));
        drop(turn);
        assert!(is_free(&folder));
    }

    #[test]
    fn waiting_ends_with_the_turn_of_the_other_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let running = AtomicBool::new(false);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let _turn = RepoTurn::wait(dir.path());
                    assert!(!running.swap(true, Ordering::SeqCst), "overlap");
                    thread::sleep(Duration::from_millis(5));
                    running.store(false, Ordering::SeqCst);
                });
            }
        });
    }
}
