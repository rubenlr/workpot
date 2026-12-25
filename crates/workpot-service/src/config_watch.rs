//! Takes up edits of `config.toml` soon after they are made.
//!
//! Watches folders and not the file, because editors and Workpot itself put another file in its
//! place. Looks at the file regularly as well, so an edit is also found when nothing tells of it.

use crate::scheduler::Background;
use crate::server::Shared;
use crate::watch::{Folder, StartWatcher, Watcher, apply};
use notify_debouncer_full::DebounceEventResult;
use std::fs;
use std::path::Path;
use std::sync::Weak;
use std::time::{Duration, Instant};

/// More links than this in a row are a circle.
const MAX_LINKS: usize = 40;

/// How the thread finds edits.
pub(crate) struct ConfigLook {
    /// Not the watcher of the projects, which can be at its limit, or in pieces.
    pub(crate) start_watcher: StartWatcher,
    /// Between two looks when nothing tells of an edit.
    pub(crate) interval: Duration,
}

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
    /// Not before, or a watcher that always fails would keep the thread busy.
    next_attempt: Option<Instant>,
    is_failure_logged: bool,
}

/// Runs until the service stops.
pub(crate) fn run(shared: &Weak<Shared>, background: &Background) {
    let mut watch = ConfigWatch {
        background,
        watcher: None,
        folders: Vec::new(),
        next_attempt: None,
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
        let mail = background.config_mail.wait(background.config_look.interval);
        match mail.failure {
            Some(reason) => watch.give_up(&reason),
            None if watch.watcher.is_some() => watch.is_failure_logged = false,
            None => {}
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
        let is_too_early = self.next_attempt.is_some_and(|time| Instant::now() < time);
        if self.folders == folders && (self.watcher.is_some() || is_too_early) {
            return;
        }
        let result = self.watch(&folders);
        self.folders = folders;
        if let Err(reason) = result {
            self.give_up(&reason);
        }
    }

    fn watch(&mut self, folders: &[Folder]) -> Result<(), String> {
        // A new one each time: this happens rarely, and the old one may watch a folder that is gone.
        self.watcher = None;
        if folders.is_empty() {
            return Err("its folder is missing".into());
        }
        let background = self.background.this();
        let on_events = Box::new(move |result: DebounceEventResult| {
            let errors = result.err().unwrap_or_default();
            let failure = errors.first().map(ToString::to_string);
            if let Some(background) = background.upgrade() {
                background.config_mail.post(|mail| {
                    if failure.is_some() {
                        mail.failure = failure;
                    }
                });
            }
        });
        let start = &self.background.config_look.start_watcher;
        let mut watcher = start(on_events).map_err(|e| e.to_string())?;
        let operations = folders.iter().map(Folder::watch).collect();
        let failed =
            apply(watcher.as_mut(), operations).map_err(|failure| format!("{failure:?}"))?;
        if let Some((folder, failure)) = failed.iter().next() {
            return Err(format!("{}: {failure:?}", folder.display()));
        }
        self.watcher = Some(watcher);
        Ok(())
    }

    fn give_up(&mut self, reason: &str) {
        let interval = self.background.config_look.interval;
        self.watcher = None;
        self.next_attempt = Some(Instant::now() + interval);
        if !self.is_failure_logged {
            let seconds = interval.as_secs();
            log::warn!(
                "cannot watch config.toml, so edits are found within {seconds} seconds: {reason}"
            );
            self.is_failure_logged = true;
        }
    }
}

/// The folder of the file and, when that is a link, the ones that it leads to. Also when there is
/// no file at the end.
fn folders_of(config: &Path) -> Vec<Folder> {
    let mut folders: Vec<Folder> = Vec::new();
    let mut file = config.to_path_buf();
    for _ in 0..MAX_LINKS {
        let Some(parent) = file.parent() else {
            break;
        };
        // Two paths can lead to the same folder.
        if let Some(folder) = Folder::find(parent.to_path_buf(), false)
            && !folders.iter().any(|other| other.is_same(&folder))
        {
            folders.push(folder);
        }
        let Ok(target) = fs::read_link(&file) else {
            break;
        };
        file = parent.join(target);
    }
    folders
}
