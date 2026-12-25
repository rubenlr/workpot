//! Which folders of a git directory to watch, and what an event in one of them means.

use notify::{ErrorKind, PathOp, RecommendedWatcher, UpdatePathsError};
use notify_debouncer_full::{
    Config as DebouncerConfig, DebounceEventResult, Debouncer, NoCache, new_debouncer_opt,
};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;
use workpot_core::services::active_projects::Look;

/// Git changes several files for one commit.
const DEBOUNCE: Duration = Duration::from_millis(500);

/// Gets events and errors, on a thread of the watcher.
pub(crate) type OnEvents = Box<dyn FnMut(DebounceEventResult) + Send>;

/// Makes a [`Watcher`]. Tests have others.
pub(crate) type StartWatcher =
    Box<dyn Fn(OnEvents) -> notify::Result<Box<dyn Watcher>> + Send + Sync>;

pub(crate) trait Watcher {
    fn update(&mut self, operations: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>>;
}

impl Watcher for Debouncer<RecommendedWatcher, NoCache> {
    fn update(&mut self, operations: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>> {
        self.update_paths(operations).map_err(Box::new)
    }
}

pub(crate) fn start_watcher() -> StartWatcher {
    Box::new(|on_events| {
        // Leaves out events for reading a file, or every look at a repo would cause the next one.
        let config = DebouncerConfig::default().with_timeout(DEBOUNCE);
        let watcher =
            new_debouncer_opt::<_, RecommendedWatcher, _>(config, on_events, NoCache::new())?;
        Ok(Box::new(watcher))
    })
}

/// A watched folder. Another one can take its place, which the watcher does not notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folder {
    pub path: PathBuf,
    is_recursive: bool,
    device: u64,
    inode: u64,
}

impl Folder {
    pub(crate) fn find(path: PathBuf, is_recursive: bool) -> Option<Self> {
        let metadata = fs::metadata(&path).ok().filter(fs::Metadata::is_dir)?;
        Some(Self {
            path,
            is_recursive,
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }

    /// Whatever the paths are.
    pub(crate) fn is_same(&self, other: &Self) -> bool {
        (self.device, self.inode) == (other.device, other.inode)
    }

    pub(crate) fn watch(&self) -> PathOp {
        if self.is_recursive {
            PathOp::watch_recursive(&self.path)
        } else {
            PathOp::watch_non_recursive(&self.path)
        }
    }

    pub(crate) fn unwatch(&self) -> PathOp {
        PathOp::unwatch(&self.path)
    }
}

/// The folders to watch for a git directory, as far as they are there. `objects` is not among
/// them: it has nothing to tell, and thousands of files.
pub(crate) fn folders_of(git_dir: &Path) -> Vec<Folder> {
    [
        (git_dir.to_path_buf(), false),
        (git_dir.join("refs"), true),
        (git_dir.join("worktrees"), true),
    ]
    .into_iter()
    .filter_map(|(path, is_recursive)| Folder::find(path, is_recursive))
    .collect()
}

/// Whether an event for this path can matter. Asked before anybody knows which repo it is in.
pub(crate) fn can_matter(path: &Path) -> bool {
    path.extension() != Some(OsStr::new("lock"))
}

/// What to look at again after an event for `path`. `None` when it says nothing about the repo
/// with this git directory.
pub(crate) fn what_to_look_at(git_dir: &Path, path: &Path) -> Option<Look> {
    if !can_matter(path) {
        return None;
    }
    let names: Vec<&str> = path
        .strip_prefix(git_dir)
        .ok()?
        .components()
        .map(|name| match name {
            Component::Normal(name) => name.to_str().unwrap_or_default(),
            _ => "",
        })
        .collect();
    match names.as_slice() {
        // An edited file changes nothing here, but `git add` and `git status` write the index.
        ["index"] => Some(Look::at(git_dir.to_path_buf(), false)),
        ["HEAD"] => Some(Look::at(git_dir.to_path_buf(), true)),
        [] | ["packed-refs" | "worktrees"] | ["refs", ..] => Some(Look::EVERYTHING),
        ["worktrees", name, "index"] => Some(Look::at(worktree(git_dir, name), false)),
        ["worktrees", name] | ["worktrees", name, "HEAD" | "gitdir"] => {
            Some(Look::at(worktree(git_dir, name), true))
        }
        _ => None,
    }
}

fn worktree(git_dir: &Path, name: &str) -> PathBuf {
    git_dir.join("worktrees").join(name)
}

/// Why a folder is not watched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The system watches no more folders for this user or process.
    Limit,
    Other(String),
}

impl From<&notify::Error> for Failure {
    fn from(error: &notify::Error) -> Self {
        match error.kind {
            ErrorKind::MaxFilesWatch => Self::Limit,
            _ => Self::Other(error.to_string()),
        }
    }
}

/// Apply all `operations` that can be applied, and return the folders that are not watched now
/// but should be. `operations` begin with what is not to be watched any more.
///
/// Fails when nobody knows what the watcher still watches.
pub(crate) fn apply(
    watcher: &mut dyn Watcher,
    mut operations: Vec<PathOp>,
) -> Result<HashMap<PathBuf, Failure>, Failure> {
    let mut failed = HashMap::new();
    while !operations.is_empty() {
        let Err(error) = watcher.update(operations) else {
            break;
        };
        let failure = Failure::from(&error.source);
        let mut give_up = |paths: Vec<PathBuf>| {
            failed.extend(paths.into_iter().map(|path| (path, failure.clone())));
        };
        match error.origin {
            None => return Err(failure),
            Some(PathOp::Unwatch(path)) => {
                // The folder is gone, and the watch with it.
                log::debug!("cannot stop watching {}: {failure:?}", path.display());
            }
            Some(operation) => give_up(vec![operation.into_path()]),
        }
        operations = error.remaining;
        if failure == Failure::Limit {
            // The others would fail as well, and trying is expensive.
            give_up(to_watch(&operations));
            operations.retain(|operation| matches!(operation, PathOp::Unwatch(_)));
        }
    }
    Ok(failed)
}

fn to_watch(operations: &[PathOp]) -> Vec<PathBuf> {
    operations
        .iter()
        .filter(|operation| matches!(operation, PathOp::Watch(..)))
        .map(|operation| operation.as_path().to_path_buf())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_say_what_to_look_at() {
        let git_dir = Path::new("/code/api/.git");
        let main = |graph| Some(Look::at(git_dir.to_path_buf(), graph));
        let linked = |graph| Some(Look::at(git_dir.join("worktrees/topic"), graph));
        for (path, expected) in [
            ("index", main(false)),
            ("HEAD", main(true)),
            ("", Some(Look::EVERYTHING)),
            ("packed-refs", Some(Look::EVERYTHING)),
            ("refs", Some(Look::EVERYTHING)),
            ("refs/heads/feature/one", Some(Look::EVERYTHING)),
            ("refs/remotes/origin/main", Some(Look::EVERYTHING)),
            ("worktrees", Some(Look::EVERYTHING)),
            ("worktrees/topic", linked(true)),
            ("worktrees/topic/HEAD", linked(true)),
            ("worktrees/topic/gitdir", linked(true)),
            ("worktrees/topic/index", linked(false)),
            // Written by every fetch and every commit, and by whoever looks closely.
            ("index.lock", None),
            ("HEAD.lock", None),
            ("refs/heads/main.lock", None),
            ("worktrees/topic/index.lock", None),
            ("FETCH_HEAD", None),
            ("COMMIT_EDITMSG", None),
            ("objects/ab/cdef", None),
            ("logs/HEAD", None),
            ("worktrees/topic/logs/HEAD", None),
            // Another repo, with its own git directory.
            ("modules/library/HEAD", None),
        ] {
            assert_eq!(
                what_to_look_at(git_dir, &git_dir.join(path)),
                expected,
                "{path}"
            );
        }
        assert_eq!(
            what_to_look_at(git_dir, Path::new("/code/web/.git/HEAD")),
            None
        );
        assert_eq!(
            what_to_look_at(git_dir, Path::new("/code/api/.git2/HEAD")),
            None
        );
    }

    /// Fails for `bad`, and with the error of the system for more than `limit` folders.
    struct Picky {
        limit: usize,
        bad: PathBuf,
        watched: Vec<PathBuf>,
    }

    impl Watcher for Picky {
        fn update(&mut self, operations: Vec<PathOp>) -> Result<(), Box<UpdatePathsError>> {
            let mut operations = operations.into_iter();
            while let Some(operation) = operations.next() {
                let path = operation.as_path().to_path_buf();
                let is_unwatch = matches!(operation, PathOp::Unwatch(_));
                let error = if is_unwatch && !self.watched.contains(&path) {
                    ErrorKind::WatchNotFound
                } else if is_unwatch {
                    self.watched.retain(|watched| *watched != path);
                    continue;
                } else if path == self.bad {
                    ErrorKind::PathNotFound
                } else if self.watched.len() >= self.limit {
                    ErrorKind::MaxFilesWatch
                } else {
                    self.watched.push(path);
                    continue;
                };
                let source = notify::Error::new(error);
                let remaining = operations.collect();
                let error = UpdatePathsError::new(source, Some(operation), remaining);
                return Err(Box::new(error));
            }
            Ok(())
        }
    }

    #[test]
    fn one_folder_that_cannot_be_watched_does_not_stop_the_others() {
        let mut watcher = Picky {
            limit: 3,
            bad: "/bad".into(),
            watched: vec!["/old".into()],
        };
        let failed = apply(
            &mut watcher,
            vec![
                PathOp::unwatch("/unknown"),
                PathOp::unwatch("/old"),
                PathOp::watch_recursive("/bad"),
                PathOp::watch_recursive("/one"),
                PathOp::watch_non_recursive("/two"),
                PathOp::watch_recursive("/three"),
                PathOp::watch_recursive("/four"),
                PathOp::watch_recursive("/five"),
            ],
        )
        .expect("known state");

        let expected = ["/one", "/two", "/three"].map(PathBuf::from);
        assert_eq!(watcher.watched, expected);
        assert_eq!(failed.len(), 3);
        assert!(matches!(failed[Path::new("/bad")], Failure::Other(_)));
        for path in ["/four", "/five"] {
            assert_eq!(failed[Path::new(path)], Failure::Limit, "{path}");
        }
    }

    #[test]
    fn folder_that_was_replaced_is_another_one() {
        let directory = tempfile::tempdir().expect("tempdir");
        let git_dir = directory.path().join("git");
        assert_eq!(folders_of(&git_dir), []);
        fs::create_dir_all(git_dir.join("refs")).expect("mkdir");
        let before = folders_of(&git_dir);
        assert_eq!(before.len(), 2);
        assert_eq!(folders_of(&git_dir), before);

        // Before the old one goes, or the new one could get the same number.
        fs::create_dir(git_dir.join("new")).expect("mkdir");
        fs::remove_dir(git_dir.join("refs")).expect("remove");
        fs::rename(git_dir.join("new"), git_dir.join("refs")).expect("rename");
        fs::create_dir(git_dir.join("worktrees")).expect("mkdir");

        let after = folders_of(&git_dir);
        assert_eq!(after.len(), 3);
        assert_eq!(after[0], before[0]);
        assert_ne!(after[1], before[1]);
    }
}
