//! Takes up edits of `config.toml` soon after they are made.
//!
//! Watches folders and not the file, because editors and Workpot itself put another file in its
//! place. Looks at the file regularly as well, so an edit is also found when nothing tells of it.

use crate::scheduler::{Background, LONGEST_WAIT};
use crate::server::Shared;
use crate::watch::{Folder, Watcher, apply};
use notify_debouncer_full::DebounceEventResult;
use std::fs;
use std::path::Path;
use std::sync::Weak;

/// What the thread gets from others.
#[derive(Default)]
pub(crate) struct ConfigMail {
    /// Why the watcher does not work any more.
    failure: Option<String>,
}

struct ConfigWatch<'a> {
    background: &'a Background,
    watcher: Option<Box<dyn Watcher>>,
    folders: Vec<Folder>,
    is_failure_logged: bool,
}

/// Runs until the service stops.
pub(crate) fn run(shared: &Weak<Shared>, background: &Background) {
    let mut watch = ConfigWatch {
        background,
        watcher: None,
        folders: Vec::new(),
        is_failure_logged: false,
    };
    while !background.is_stopping() {
        {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            // Before the look, or an edit in between would be found late.
            watch.follow(shared.state().config_path());
            take_up_edit(&shared);
        }
        let mail = background.config_mail.wait(LONGEST_WAIT);
        if let Some(reason) = mail.failure {
            watch.give_up(&reason);
        }
    }
}

fn take_up_edit(shared: &Shared) {
    let state = shared.state();
    if let Err(e) = state.reload_config()
        && state.config_problem().is_none()
    {
        // Problems of the file itself are logged once, by whoever finds them first.
        log::warn!("cannot tell whether config.toml has changed: {e}");
    }
}

impl ConfigWatch<'_> {
    /// Watch the folders that the file is in now.
    fn follow(&mut self, config: &Path) {
        let folders = folders_of(config);
        if self.watcher.is_some() && self.folders == folders {
            return;
        }
        match self.watch(&folders) {
            Ok(()) => {
                self.folders = folders;
                self.is_failure_logged = false;
            }
            Err(reason) => self.give_up(&reason),
        }
    }

    fn watch(&mut self, folders: &[Folder]) -> Result<(), String> {
        let background = self.background.this();
        let on_events = Box::new(move |result: DebounceEventResult| {
            let failure = result.err().and_then(|errors| {
                let error = errors.first()?;
                Some(error.to_string())
            });
            if let Some(background) = background.upgrade() {
                background.config_mail.post(|mail| {
                    if failure.is_some() {
                        mail.failure = failure;
                    }
                });
            }
        });
        // A new one each time: this happens rarely, and the old one may watch a folder that is gone.
        self.watcher = None;
        let mut watcher =
            (self.background.start_config_watcher)(on_events).map_err(|e| e.to_string())?;
        let operations = folders.iter().map(Folder::watch).collect();
        let failed =
            apply(watcher.as_mut(), operations).map_err(|failure| format!("{failure:?}"))?;
        if let Some((folder, failure)) = failed.iter().next() {
            return Err(format!("{}: {failure:?}", folder.display()));
        }
        self.watcher = Some(watcher);
        Ok(())
    }

    /// Until the next attempt, which comes with the next look.
    fn give_up(&mut self, reason: &str) {
        self.watcher = None;
        if !self.is_failure_logged {
            let seconds = LONGEST_WAIT.as_secs();
            log::warn!(
                "cannot watch config.toml, so edits are found within {seconds} seconds: {reason}"
            );
            self.is_failure_logged = true;
        }
    }
}

/// The folder of the file, and the one it is really in when it is a link.
fn folders_of(config: &Path) -> Vec<Folder> {
    let target = fs::canonicalize(config).ok();
    let mut folders: Vec<Folder> = [Some(config), target.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(|file| Folder::find(file.parent()?.to_path_buf(), false))
        .collect();
    // Two paths can lead to the same folder.
    folders.dedup_by(|one, other| one.is_same(other));
    folders
}
