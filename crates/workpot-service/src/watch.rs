//! Keeps the git state of the active projects current, without a sync.
//!
//! The git directories tell of commits, branches and so on. Edited files show there only when git
//! is used, so every project is also looked at regularly. That is all for the projects that
//! cannot be watched.

mod folders;

use crate::scheduler::Background;
use crate::server::Shared;
use folders::{Failure, can_matter, folders_of, what_to_look_at};
use notify::PathOp;
use notify_debouncer_full::DebounceEventResult;
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::mem;
use std::path::PathBuf;
use std::sync::Weak;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use workpot_core::RepoTurn;
use workpot_core::services::active_projects::{ActiveProject, Look};

pub(crate) use folders::{Folder, OnEvents, StartWatcher, Watcher, apply, start_watcher};

/// A sync changes many repos, and each of them could make another project active.
const LIST_DELAY: Duration = Duration::from_millis(250);

/// Pause between two looks at a project after events. A rebase causes a lot of them.
const LEAST_PAUSE: Duration = Duration::from_secs(1);

/// Looking at one project after events takes at most one part in this many of the time...
const EVENT_SHARE: u32 = 5;
/// ...and looking at all of them regularly at most one in this many.
const POLL_SHARE: u32 = 50;
/// Even so, look at least this often.
const LONGEST_PAUSE: Duration = Duration::from_secs(10 * 60);

/// When to ask again whether somebody still works on a repo, or a sync still runs.
const ASK_AGAIN: Duration = Duration::from_secs(1);

/// When to try again to watch what could not be watched.
const WATCH_AGAIN: Duration = Duration::from_secs(10 * 60);

/// Beyond this many changed files it is cheaper to look at everything.
const MAX_PATHS: usize = 5000;

/// What the thread that watches gets from others.
#[derive(Default)]
pub(crate) struct Mail {
    /// Another project may have become active.
    pub(crate) catalog_changed: bool,
    changed_paths: BTreeSet<PathBuf>,
    /// The watcher has missed something.
    is_incomplete: bool,
    failures: Vec<(Failure, Vec<PathBuf>)>,
}

/// Projects that are only looked at regularly, for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unwatched {
    count: usize,
    active: usize,
    failure: Failure,
}

impl fmt::Display for Unwatched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (count, active) = (self.count, self.active);
        write!(f, "{count} of {active} active projects are not watched: ")?;
        match &self.failure {
            Failure::Limit if cfg!(target_os = "linux") => write!(
                f,
                "the system watches no more folders (see fs.inotify.max_user_watches)"
            ),
            Failure::Limit => write!(f, "the system watches no more folders"),
            Failure::Other(reason) => write!(f, "{reason}"),
        }?;
        write!(f, "; their changes show up later")
    }
}

/// An active project, and what is still to be done for it.
struct Watched {
    project: ActiveProject,
    /// Empty when it is not watched, or its git directory is missing.
    folders: Vec<Folder>,
    failure: Option<Failure>,
    to_look_at: Option<Look>,
    /// Something has changed. Comes before what is only looked at regularly.
    is_urgent: bool,
    not_before: Duration,
    /// Was looked at while a sync ran, which may store what it has read before that.
    look_again_after_sync: bool,
}

impl Watched {
    fn new(project: ActiveProject) -> Self {
        Self {
            project,
            folders: Vec::new(),
            failure: None,
            to_look_at: Some(Look::EVERYTHING),
            is_urgent: true,
            not_before: Duration::ZERO,
            look_again_after_sync: false,
        }
    }

    fn look_at(&mut self, look: Look, is_urgent: bool) {
        self.to_look_at = Some(match self.to_look_at.take() {
            Some(other) => other.and(look),
            None => look,
        });
        self.is_urgent |= is_urgent;
    }
}

struct Watch<'a> {
    background: &'a Background,
    watcher: Option<Box<dyn Watcher>>,
    /// Most important first.
    projects: Vec<Watched>,
    next_list: Option<Duration>,
    /// Time from one round to the next one, as configured.
    interval: Duration,
    /// `None` before the first round.
    round_started: Option<Duration>,
    /// Time spent on the looks of this round.
    round_cost: Duration,
    next_attempt: Duration,
}

/// Runs until the service stops.
pub(crate) fn run(shared: &Weak<Shared>, background: &Background) {
    background.is_reading.store(false, Ordering::SeqCst);
    let mut watch = Watch::new(background);
    let mut pause = Duration::ZERO;
    loop {
        let mail = background.mail.wait(pause);
        if background.is_stopping() {
            return;
        }
        let now = background.clock.now();
        watch.open(mail, now);
        {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            watch.read_interval(&shared);
            if watch.next_round() <= now {
                watch.start_round(&shared, now);
            } else if watch.next_list.is_some_and(|time| time <= now) {
                watch.list(&shared);
            }
            if shared.turns.running_sync().is_none() {
                watch.repeat_after_sync();
            }
        }
        if let Some(index) = watch.next_project(now) {
            watch.look(shared, index);
            pause = Duration::ZERO;
        } else {
            pause = background.wait_until(watch.next_time(now));
        }
    }
}

impl<'a> Watch<'a> {
    fn new(background: &'a Background) -> Self {
        Self {
            background,
            watcher: None,
            projects: Vec::new(),
            next_list: None,
            interval: LONGEST_PAUSE,
            round_started: None,
            round_cost: Duration::ZERO,
            next_attempt: Duration::ZERO,
        }
    }

    fn open(&mut self, mail: Mail, now: Duration) {
        if mail.catalog_changed {
            self.next_list.get_or_insert(now + LIST_DELAY);
        }
        for (failure, paths) in mail.failures {
            self.note_failure(&failure, &paths);
        }
        if mail.is_incomplete {
            log::info!("events were lost; looking at all active projects");
            for watched in &mut self.projects {
                watched.look_at(Look::EVERYTHING, true);
            }
        }
        let mut to_check = Vec::new();
        for (index, watched) in self.projects.iter_mut().enumerate() {
            let git_dir = &watched.project.git_common_dir;
            let looks = mail
                .changed_paths
                .range(git_dir.clone()..)
                .take_while(|path| path.starts_with(git_dir))
                .filter_map(|path| what_to_look_at(git_dir, path));
            if let Some(look) = looks.reduce(Look::and) {
                // Another folder may be at the place of the watched one.
                if look.only.is_none() {
                    to_check.push(index);
                }
                watched.look_at(look, true);
            }
        }
        self.watch_folders(&to_check);
    }

    /// The watcher ran into its limit later, for a new folder in `refs` for example.
    fn note_failure(&mut self, failure: &Failure, paths: &[PathBuf]) {
        let mut affected = Vec::new();
        for (index, watched) in self.projects.iter().enumerate() {
            let git_dir = &watched.project.git_common_dir;
            if paths.iter().any(|path| path.starts_with(git_dir)) {
                affected.push(index);
            }
        }
        if affected.is_empty() {
            log::warn!("watching the active projects: {failure:?} {paths:?}");
            return;
        }
        for index in affected {
            self.give_up(index, failure.clone());
        }
        self.tell_unwatched();
    }

    fn give_up(&mut self, index: usize, failure: Failure) {
        let watched = &mut self.projects[index];
        let git_dir = watched.project.git_common_dir.display();
        if watched.failure.as_ref() != Some(&failure) {
            log::debug!("cannot watch {git_dir}: {failure:?}");
        }
        watched.failure = Some(failure);
        let operations = watched.folders.drain(..).map(|folder| folder.unwatch());
        let operations = operations.collect();
        self.apply(operations);
    }

    fn apply(&mut self, operations: Vec<PathOp>) -> HashMap<PathBuf, Failure> {
        let Some(watcher) = self.watcher.as_deref_mut() else {
            return HashMap::new();
        };
        apply(watcher, operations).unwrap_or_else(|failure| {
            // Start over with a new one later.
            self.watcher = None;
            for watched in &mut self.projects {
                watched.folders.clear();
                watched.failure = Some(failure.clone());
            }
            HashMap::new()
        })
    }

    /// Look at the state of all projects, and at everything that events may not have told.
    fn start_round(&mut self, shared: &Shared, now: Duration) {
        self.round_started = Some(now);
        self.round_cost = Duration::ZERO;
        self.list(shared);
        if self.next_attempt <= now {
            for watched in &mut self.projects {
                watched.failure = None;
            }
            self.next_attempt = now + WATCH_AGAIN;
        }
        let all: Vec<usize> = (0..self.projects.len()).collect();
        for index in self.watch_folders(&all) {
            self.projects[index].look_at(Look::EVERYTHING, false);
        }
        self.tell_unwatched();
        for watched in &mut self.projects {
            watched.look_at(Look::STATES, false);
        }
    }

    fn read_interval(&mut self, shared: &Shared) {
        match shared.state().config() {
            Ok(config) => {
                let seconds = config.service.active_refresh_seconds;
                self.interval = Duration::from_secs(seconds.into());
            }
            Err(e) => log::error!("cannot read the configuration: {e}"),
        }
    }

    fn next_round(&self) -> Duration {
        let Some(started) = self.round_started else {
            return Duration::ZERO;
        };
        let rest = (self.round_cost * POLL_SHARE).min(LONGEST_PAUSE);
        started + self.interval.max(rest)
    }

    /// Find out which projects are active now.
    fn list(&mut self, shared: &Shared) {
        self.next_list = None;
        let active = match shared.state().active_projects() {
            Ok(active) => active,
            Err(e) => {
                log::warn!("cannot tell which projects are active: {e}");
                return;
            }
        };
        let mut before: HashMap<PathBuf, Watched> = mem::take(&mut self.projects)
            .into_iter()
            .map(|watched| (watched.project.git_common_dir.clone(), watched))
            .collect();
        let mut new = Vec::new();
        for project in active {
            let watched = if let Some(mut watched) = before.remove(&project.git_common_dir) {
                if watched.project != project {
                    watched.project = project;
                    watched.look_at(Look::EVERYTHING, true);
                }
                watched
            } else {
                new.push(self.projects.len());
                Watched::new(project)
            };
            self.projects.push(watched);
        }
        let gone = before.values().flat_map(|watched| &watched.folders);
        let operations: Vec<PathOp> = gone.map(Folder::unwatch).collect();
        let has_room = !operations.is_empty();
        self.apply(operations);
        if has_room {
            // What could not be watched may fit now.
            self.next_attempt = Duration::ZERO;
        }
        self.watch_folders(&new);
        self.tell_unwatched();
    }

    /// Watch the folders that these projects have now. Does nothing for those that are watched
    /// already, or could not be. Returns the projects whose folders differ from before.
    fn watch_folders(&mut self, projects: &[usize]) -> Vec<usize> {
        let mut changed = Vec::new();
        let (mut to_unwatch, mut to_watch) = (Vec::new(), Vec::new());
        for &index in projects {
            let watched = &mut self.projects[index];
            if watched.failure.is_some() {
                continue;
            }
            let folders = folders_of(&watched.project.git_common_dir);
            if folders == watched.folders {
                continue;
            }
            let is_new = |folder: &&Folder| !watched.folders.contains(folder);
            to_watch.extend(folders.iter().filter(is_new).map(Folder::watch));
            let is_gone = |folder: &&Folder| !folders.contains(folder);
            to_unwatch.extend(watched.folders.iter().filter(is_gone).map(Folder::unwatch));
            watched.folders = folders;
            changed.push(index);
        }
        if changed.is_empty() {
            return changed;
        }
        to_unwatch.append(&mut to_watch);
        let failed = self.start_and_apply(to_unwatch);
        for &index in &changed {
            let folders = &self.projects[index].folders;
            let failure = folders.iter().find_map(|folder| failed.get(&folder.path));
            if let Some(failure) = failure.cloned() {
                self.give_up(index, failure);
            }
        }
        self.tell_unwatched();
        changed
    }

    fn start_and_apply(&mut self, operations: Vec<PathOp>) -> HashMap<PathBuf, Failure> {
        if self.watcher.is_none() {
            match (self.background.start_watcher)(self.on_events()) {
                Ok(watcher) => self.watcher = Some(watcher),
                Err(e) => {
                    let failure = Failure::from(&e);
                    let paths = operations.into_iter().map(PathOp::into_path);
                    return paths.map(|path| (path, failure.clone())).collect();
                }
            }
        }
        self.apply(operations)
    }

    fn on_events(&self) -> OnEvents {
        let background = self.background.this();
        Box::new(move |result| {
            if let Some(background) = background.upgrade() {
                deliver(&background, result);
            }
        })
    }

    /// Log and show it when that has changed.
    fn tell_unwatched(&self) {
        let mut failures = self.projects.iter().filter_map(|w| w.failure.as_ref());
        let first = failures.next().cloned();
        let now = first.map(|failure| Unwatched {
            count: failures.count() + 1,
            active: self.projects.len(),
            failure,
        });
        let mut before = self.background.unwatched();
        if before.is_none()
            && let Some(unwatched) = &now
        {
            log::warn!("{unwatched}");
        }
        *before = now;
    }

    fn repeat_after_sync(&mut self) {
        for watched in &mut self.projects {
            if mem::take(&mut watched.look_again_after_sync) {
                watched.look_at(Look::EVERYTHING, true);
            }
        }
    }

    /// The project to look at now.
    fn next_project(&self, now: Duration) -> Option<usize> {
        let is_ready =
            |watched: &Watched| watched.to_look_at.is_some() && watched.not_before <= now;
        let ready = || {
            let projects = self.projects.iter().enumerate();
            projects.filter(|(_, watched)| is_ready(watched))
        };
        let (index, _) = ready()
            .find(|(_, watched)| watched.is_urgent)
            .or_else(|| ready().next())?;
        Some(index)
    }

    /// When there is something to do again, unless mail comes before.
    fn next_time(&self, now: Duration) -> Duration {
        let after_sync = self.projects.iter().any(|w| w.look_again_after_sync);
        self.projects
            .iter()
            .filter(|watched| watched.to_look_at.is_some())
            .map(|watched| watched.not_before)
            .chain(self.next_list)
            .chain(after_sync.then(|| now + ASK_AGAIN))
            .fold(self.next_round(), Duration::min)
    }

    /// Look at one project, and store what has changed.
    fn look(&mut self, shared: &Weak<Shared>, index: usize) {
        let background = self.background;
        let watched = &mut self.projects[index];
        let Some(look) = watched.to_look_at.take() else {
            return;
        };
        let was_urgent = mem::take(&mut watched.is_urgent);
        // Whoever works on the repo looks at it afterwards. What this sees now would be old then.
        let is_busy = |project: &ActiveProject| RepoTurn::is_taken(&project.git_common_dir);
        let is_syncing = || {
            let shared = shared.upgrade();
            shared.is_some_and(|shared| shared.turns.running_sync().is_some())
        };
        let started = Instant::now();
        let mut snapshot = None;
        let mut may_be_overwritten = is_syncing();
        if !is_busy(&watched.project) {
            background.is_reading.store(true, Ordering::SeqCst);
            snapshot = Some(watched.project.look(&look));
            background.is_reading.store(false, Ordering::SeqCst);
        }
        if background.is_stopping() {
            return;
        }
        let Some(snapshot) = snapshot.filter(|_| !is_busy(&watched.project)) else {
            watched.look_at(look, was_urgent);
            watched.not_before = background.clock.now() + ASK_AGAIN;
            return;
        };
        if let Some(shared) = shared.upgrade()
            && let Err(e) = shared.state().save_snapshot(snapshot)
        {
            let git_dir = watched.project.git_common_dir.display();
            log::warn!("cannot store the state of {git_dir}: {e}");
        }
        may_be_overwritten |= is_syncing();
        watched.look_again_after_sync |= may_be_overwritten;

        self.rest_after(index, was_urgent, started.elapsed());
    }

    /// Put off the next look, so that looking takes only its share of the time.
    fn rest_after(&mut self, index: usize, was_urgent: bool, cost: Duration) {
        if was_urgent {
            let pause = (cost * (EVENT_SHARE - 1)).clamp(LEAST_PAUSE, LONGEST_PAUSE);
            self.projects[index].not_before = self.background.clock.now() + pause;
        } else {
            self.round_cost += cost;
        }
    }
}

fn deliver(background: &Background, result: DebounceEventResult) {
    match result {
        Ok(events) => {
            let is_incomplete = events.iter().any(|event| event.need_rescan());
            let mut paths = events
                .into_iter()
                .flat_map(|event| event.event.paths)
                .filter(|path| can_matter(path))
                .peekable();
            if !is_incomplete && paths.peek().is_none() {
                return;
            }
            background.mail.post(|mail| {
                mail.is_incomplete |= is_incomplete;
                mail.changed_paths.extend(paths);
                if mail.changed_paths.len() > MAX_PATHS {
                    mail.changed_paths.clear();
                    mail.is_incomplete = true;
                }
            });
        }
        Err(errors) => background.mail.post(|mail| {
            let failures = errors.iter().map(|e| (Failure::from(e), e.paths.clone()));
            mail.failures.extend(failures);
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scheduler::SystemClock;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn projects_that_take_long_are_looked_at_less_often() {
        let background = Background::new(Box::new(SystemClock), start_watcher(), start_watcher());
        let mut watch = Watch::new(&background);
        watch.projects.push(Watched::new(ActiveProject {
            git_common_dir: PathBuf::from("/code/api/.git"),
            locations: Vec::new(),
        }));
        watch.round_started = Some(100 * SECOND);
        watch.interval = 60 * SECOND;

        watch.rest_after(0, false, SECOND);
        assert_eq!(
            watch.next_round(),
            160 * SECOND,
            "takes less than its share"
        );
        watch.rest_after(0, false, SECOND);
        assert_eq!(watch.next_round(), 200 * SECOND, "2 of 100 seconds");
        watch.rest_after(0, false, 60 * SECOND);
        assert_eq!(
            watch.next_round(),
            700 * SECOND,
            "at least every 10 minutes"
        );

        let before = background.clock.now();
        watch.rest_after(0, true, 2 * SECOND);
        assert!(watch.projects[0].not_before >= before + 8 * SECOND);
    }
}
