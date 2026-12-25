//! The configuration in use, and how it keeps up with its file.

use crate::domain::config::ClonePolicy;
use crate::domain::{Change, Config};
use crate::error::{Result, WorkpotError};
use crate::infra::config_file::{self, Content};
use std::collections::HashSet;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::thread;
use std::time::Duration;

/// An edit counts once the file has stayed the same for this long. Many editors empty a file and
/// then fill it.
const SETTLE_TIME: Duration = Duration::from_millis(200);

/// How often to look again while somebody else goes on writing.
const MAX_ATTEMPTS: u32 = 10;

/// Every change goes into the file first. Edits of the file are taken up by [`Self::reload`] and
/// before every change, so none of them is overwritten.
///
/// Lock order: `current`, then `source`.
pub(crate) struct LiveConfig {
    path: PathBuf,
    current: RwLock<Config>,
    source: Mutex<Source>,
}

/// What is known about the file.
struct Source {
    /// The content that was looked at last. Workpot's own changes are among it, so they do not pass
    /// for edits.
    seen: Content,
    /// Why `seen` is not in use.
    problem: Option<String>,
    /// How many edits were taken up.
    edits: u64,
    /// For syncs that have begun before an edit was taken up. See [`LiveConfig::for_sync`].
    before_edit: Option<Config>,
    /// Names of the remote sources that an edit has changed since the running sync began.
    edited_remotes: HashSet<String>,
}

impl LiveConfig {
    /// The file must exist and be valid: there is nothing from before to go on with.
    pub(crate) fn open(path: PathBuf) -> Result<Self> {
        let seen = config_file::read(&path);
        let config = match &seen {
            Content::Text(raw) => config_file::parse(raw)?,
            Content::Missing => return Err(WorkpotError::Config("the file is missing".into())),
            Content::Unreadable(reason) => return Err(WorkpotError::Config(reason.clone())),
        };
        Ok(Self {
            path,
            current: RwLock::new(config),
            source: Mutex::new(Source {
                seen,
                problem: None,
                edits: 0,
                before_edit: None,
                edited_remotes: HashSet::new(),
            }),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn read(&self) -> Result<RwLockReadGuard<'_, Config>> {
        self.current.read().map_err(lock_poison)
    }

    pub(crate) fn write(&self) -> Result<RwLockWriteGuard<'_, Config>> {
        self.current.write().map_err(lock_poison)
    }

    fn source(&self) -> MutexGuard<'_, Source> {
        self.source.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Why the file is not in use as it is now.
    pub(crate) fn problem(&self) -> Option<String> {
        self.source().problem.clone()
    }

    /// Grows with every edit of the file that is taken up, but not with [`Self::update`].
    pub(crate) fn edits(&self) -> u64 {
        self.source().edits
    }

    /// The next sync takes the newest configuration. Call it when one starts. Returns the
    /// [`Self::edits`] that it knows of.
    pub(crate) fn start_sync(&self) -> u64 {
        let mut source = self.source();
        source.before_edit = None;
        source.edited_remotes.clear();
        source.edits
    }

    /// Whether somebody has edited this remote source in the file since [`Self::start_sync`]. The
    /// user may have done that to stop the sync, which must delete nothing more for it.
    pub(crate) fn is_remote_edited(&self, name: &str) -> bool {
        self.source().edited_remotes.contains(name)
    }

    /// The configuration that a running sync follows: the one it has started with, and what was
    /// changed since then through [`Self::update`]. Otherwise it would put back a repo that the
    /// user has just removed. An edit of the file has to wait for the next sync, which is the first
    /// one that removes repos because of it.
    pub(crate) fn for_sync(&self) -> Result<Config> {
        let current = self.read()?;
        let before_edit = self.source().before_edit.clone();
        Ok(before_edit.unwrap_or_else(|| current.clone()))
    }

    /// Take up an edit of the file. Fails when the file cannot be used, and leaves the
    /// configuration as it is.
    ///
    /// `changes` gets what is to be told, also after an error.
    pub(crate) fn reload(&self, changes: &mut Vec<Change>) -> Result<()> {
        for _ in 0..MAX_ATTEMPTS {
            let content = self.settled_content()?;
            let mut current = self.write()?;
            let mut source = self.source();
            if config_file::read(&self.path) != content {
                continue;
            }
            source.take_up(content, &mut current, changes);
            return match &source.problem {
                Some(problem) => Err(WorkpotError::Config(problem.clone())),
                None => Ok(()),
            };
        }
        Err(config_file::keeps_changing())
    }

    /// Change the file and the configuration in use, or neither when something fails. Takes up an
    /// edit of the file first, and fails when the file cannot be used.
    ///
    /// `change` can be called more than once, always with a fresh copy. `changes` gets what is to be
    /// told, also after an error.
    pub(crate) fn update<T>(
        &self,
        changes: &mut Vec<Change>,
        change: impl Fn(&mut Config) -> Result<T>,
    ) -> Result<T> {
        for _ in 0..MAX_ATTEMPTS {
            let content = self.settled_content()?;
            let mut current = self.write()?;
            let mut source = self.source();
            if config_file::read(&self.path) != content {
                continue;
            }
            source.take_up(content, &mut current, changes);
            if let Some(problem) = &source.problem {
                return Err(WorkpotError::Config(format!(
                    "nothing was changed, because config.toml cannot be used: {problem}"
                )));
            }
            let Content::Text(raw) = &source.seen else {
                return Err(config_file::keeps_changing());
            };
            let before = config_file::parse(raw)?;
            let mut after = current.clone();
            let result = change(&mut after)?;
            if after == before {
                return Ok(result);
            }
            let text = config_file::with_changes(raw, &before, &after)?;
            if !config_file::replace(&self.path, &source.seen, &text)? {
                continue;
            }
            if let Some(config) = &mut source.before_edit
                && let Err(e) = change(config)
            {
                // It is about something that only the edit has brought in.
                log::debug!("the running sync does not get a change of the configuration: {e}");
            }
            source.seen = Content::Text(text);
            *current = after;
            changes.push(Change::Config);
            return Ok(result);
        }
        Err(config_file::keeps_changing())
    }

    /// What the file holds, once nobody writes it any more.
    fn settled_content(&self) -> Result<Content> {
        let seen = self.source().seen.clone();
        let look = || {
            (
                config_file::stamp(&self.path),
                config_file::read(&self.path),
            )
        };
        let mut current = look();
        for _ in 0..MAX_ATTEMPTS {
            if current.1 == seen {
                return Ok(current.1);
            }
            thread::sleep(SETTLE_TIME);
            let before = mem::replace(&mut current, look());
            if current == before {
                return Ok(current.1);
            }
        }
        Err(config_file::keeps_changing())
    }
}

impl Source {
    fn take_up(&mut self, content: Content, current: &mut Config, changes: &mut Vec<Change>) {
        if content == self.seen {
            return;
        }
        let usable = config_file::usable(&content, current);
        self.seen = content;
        match usable {
            Ok(edited) => {
                let was_broken = self.problem.take().is_some();
                if edited != *current {
                    let running = self.before_edit.get_or_insert_with(|| current.clone());
                    self.edited_remotes.extend(hold_back(running, &edited));
                    *current = edited;
                    self.edits += 1;
                    log::info!("config.toml has changed; its new values are in use");
                } else if was_broken {
                    log::info!("config.toml can be used again");
                } else {
                    return;
                }
                changes.push(Change::Config);
            }
            Err(problem) if self.problem.as_ref() != Some(&problem) => {
                log::warn!("config.toml is not in use, the values from before are: {problem}");
                self.problem = Some(problem);
                changes.push(Change::ConfigInvalid);
            }
            Err(_) => {}
        }
    }
}

/// A sync that runs clones nothing more for a source that somebody has edited. The user may have
/// done that to stop it. Returns the names of these sources.
fn hold_back(running: &mut Config, edited: &Config) -> Vec<String> {
    let mut names = Vec::new();
    for source in &mut running.remotes {
        if edited.remote(&source.name) != Some(source) {
            source.clone_policy = ClonePolicy::Manual;
            names.push(source.name.clone());
        }
    }
    names
}

fn lock_poison<T>(_: PoisonError<T>) -> WorkpotError {
    WorkpotError::Config("application state lock poisoned".to_string())
}
