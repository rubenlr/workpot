//! One sync at a time, whoever asks for it, and nothing else that must not run beside one.

use crate::events::Events;
use crate::protocol::{ErrorBody, Event, RunningSync, error_code, event};
use crate::server::unix_now;
use serde_json::Value;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use workpot_core::domain::Config;

type Outcome = Result<Value, ErrorBody>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Full,
    Local,
    Remote,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Local => "local",
            Self::Remote => "remote",
        }
    }
}

/// Two syncs do the same work when both are equal. A sync that started before the user added a
/// remote source does not cover a request that came after.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SyncRequest {
    pub scope: Scope,
    /// Whether to delete local clones whose repo is gone from its host. A part of the request, so
    /// that nobody who asks for it joins a sync without it, or the other way round.
    pub prune_local: bool,
    pub config: Config,
}

/// Work that has its turn.
struct Run {
    /// `None` for work that nobody can join.
    sync: Option<SyncRequest>,
    /// `None` when it is no sync.
    scope: Option<Scope>,
    started_at: i64,
    /// Still empty at the end of the turn when the work panicked.
    outcome: OnceLock<Outcome>,
}

#[derive(Default)]
struct Queue {
    current: Option<Arc<Run>>,
    /// How many wait for a turn of their own.
    waiting: usize,
    closed: bool,
    full_syncs: u64,
}

/// Hands out turns, one at a time.
///
/// Take a turn before any lock of the catalog: whoever has the turn waits for those locks.
#[derive(Default)]
pub(crate) struct Turns {
    queue: Mutex<Queue>,
    changed: Condvar,
    events: Arc<Events>,
}

/// Ends when dropped, also after a panic.
struct Turn<'a> {
    turns: &'a Turns,
    run: Arc<Run>,
    is_announced: bool,
}

impl Turn<'_> {
    /// Whoever asks what runs, or waits for this turn, sees its end before `sync.finished`; the
    /// next `sync.started` comes after it.
    fn work(mut self, work: impl FnOnce() -> Outcome) -> Outcome {
        if let Some(scope) = self.run.scope {
            self.is_announced = true;
            self.turns.events.publish(Event {
                scope: Some(scope.as_str().to_string()),
                ..Event::new(event::SYNC_STARTED)
            });
        }
        let outcome = work();
        self.run.outcome.get_or_init(|| outcome).clone()
    }
}

impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut queue = self.turns.queue();
        queue.current = None;
        let made_way = matches!(
            self.run.outcome.get(),
            Some(Err(e)) if e.code == error_code::CANCELLED
        );
        if self.run.scope == Some(Scope::Full) && !made_way {
            queue.full_syncs += 1;
        }
        if self.is_announced {
            let succeeded = matches!(self.run.outcome.get(), Some(Ok(_)));
            // Under the lock of the queue, so that the next sync cannot be announced before.
            self.turns.events.publish(Event {
                scope: self.run.scope.map(|scope| scope.as_str().to_string()),
                ok: Some(succeeded),
                ..Event::new(event::SYNC_FINISHED)
            });
        }
        drop(queue);
        self.turns.changed.notify_all();
    }
}

enum Place<'a> {
    Started(Turn<'a>),
    /// Somebody else did the same work, which has ended.
    Joined(Arc<Run>),
}

impl Turns {
    /// Tells the syncs to `events`.
    pub(crate) fn new(events: Arc<Events>) -> Self {
        Self {
            events,
            ..Self::default()
        }
    }

    /// Run `sync`, or wait for a running one that does the same and return its outcome. One that
    /// prunes joins no other, because it deletes only while its own client waits for it. Does not
    /// start one that is not `wanted` any more when its turn comes.
    pub(crate) fn sync(
        &self,
        request: SyncRequest,
        wanted: &dyn Fn() -> bool,
        sync: impl FnOnce() -> Outcome,
    ) -> Outcome {
        let scope = Some(request.scope);
        match self.join_or_start(Some(request), scope, wanted)? {
            Place::Started(turn) => turn.work(sync),
            Place::Joined(run) => run.outcome.get().cloned().unwrap_or_else(|| {
                Err(ErrorBody::new(
                    error_code::INTERNAL,
                    "the sync ended unexpectedly; see the log of the service",
                ))
            }),
        }
    }

    /// Run `work` while no sync runs, unless it is not `wanted` any more when its turn comes.
    /// Work that syncs as a part of it says so with `scope`.
    pub(crate) fn alone(
        &self,
        scope: Option<Scope>,
        wanted: &dyn Fn() -> bool,
        work: impl FnOnce() -> Outcome,
    ) -> Outcome {
        match self.join_or_start(None, scope, &|| true)? {
            Place::Started(turn) if wanted() => turn.work(work),
            _ => Err(ErrorBody::cancelled()),
        }
    }

    /// Run `work`, a full sync that nobody has asked for, once nobody else waits for a turn. It
    /// gets a function that tells whether it may go on, and should end soon when it may not.
    ///
    /// Nobody joins it: a sync that a user asks for does more. When one of those has ended while
    /// this waited, it is not needed any more and counts as cancelled.
    pub(crate) fn sync_in_background(
        &self,
        work: impl FnOnce(&(dyn Fn() -> bool + Sync)) -> Outcome,
    ) -> Outcome {
        let mut queue = self.queue();
        let full_syncs = queue.full_syncs;
        while !queue.closed && (queue.current.is_some() || queue.waiting > 0) {
            queue = self.wait(queue);
        }
        if queue.closed {
            return Err(ErrorBody::stopping());
        }
        if queue.full_syncs != full_syncs {
            return Err(ErrorBody::cancelled());
        }
        let turn = self.start(queue, None, Some(Scope::Full));
        turn.work(|| {
            work(&|| {
                let queue = self.queue();
                !queue.closed && queue.waiting == 0
            })
        })
    }

    /// How many full syncs have ended, well or not, but not because they made way.
    pub(crate) fn full_syncs(&self) -> u64 {
        self.queue().full_syncs
    }

    /// The sync that has the turn. Does not wait for it.
    pub(crate) fn running_sync(&self) -> Option<RunningSync> {
        let queue = self.queue();
        let run = queue.current.as_ref()?;
        Some(RunningSync {
            scope: run.scope?.as_str().to_string(),
            started_at: run.started_at,
        })
    }

    /// Whoever still waits for a turn gets an error instead. Running work goes on.
    pub(crate) fn close(&self) {
        self.queue().closed = true;
        self.changed.notify_all();
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, queue: MutexGuard<'a, Queue>) -> MutexGuard<'a, Queue> {
        self.changed
            .wait(queue)
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn join_or_start(
        &self,
        sync: Option<SyncRequest>,
        scope: Option<Scope>,
        wanted: &dyn Fn() -> bool,
    ) -> Result<Place<'_>, ErrorBody> {
        let mut queue = self.queue();
        loop {
            if queue.closed {
                return Err(ErrorBody::stopping());
            }
            match &queue.current {
                None => break,
                Some(run) if run.sync == sync && sync.as_ref().is_some_and(|s| !s.prune_local) => {
                    let run = Arc::clone(run);
                    self.wait_for_end(queue, &run);
                    return Ok(Place::Joined(run));
                }
                Some(_) => {
                    queue.waiting += 1;
                    queue = self.wait(queue);
                    queue.waiting -= 1;
                }
            }
        }
        // Before the turn begins, because somebody could join it.
        if !wanted() {
            return Err(ErrorBody::cancelled());
        }
        Ok(Place::Started(self.start(queue, sync, scope)))
    }

    /// The `queue` must have no turn.
    fn start(
        &self,
        mut queue: MutexGuard<'_, Queue>,
        sync: Option<SyncRequest>,
        scope: Option<Scope>,
    ) -> Turn<'_> {
        let run = Arc::new(Run {
            sync,
            scope,
            started_at: unix_now(),
            outcome: OnceLock::new(),
        });
        queue.current = Some(Arc::clone(&run));
        Turn {
            turns: self,
            run,
            is_announced: false,
        }
    }

    fn wait_for_end(&self, mut queue: MutexGuard<'_, Queue>, run: &Arc<Run>) {
        // Another turn may have begun by the time this thread wakes up.
        while queue
            .current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, run))
        {
            queue = self.wait(queue);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    const HANG: Duration = Duration::from_secs(20);

    fn request(scope: Scope) -> SyncRequest {
        SyncRequest {
            scope,
            prune_local: false,
            config: Config::default(),
        }
    }

    const WANTED: &dyn Fn() -> bool = &|| true;

    /// A joiner holds the run beside the queue and the turn itself.
    fn wait_for_joiners(turns: &Turns, joiners: usize) {
        let deadline = Instant::now() + HANG;
        let holders = || turns.queue().current.as_ref().map_or(0, Arc::strong_count);
        while holders() < 2 + joiners {
            assert!(Instant::now() < deadline, "nobody joined");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Start a sync that joiners wait for, and end it with `work`.
    fn joined_outcomes(turns: &Turns, work: impl FnOnce() -> Outcome + Send) -> Vec<Outcome> {
        const JOINERS: usize = 3;
        let (started, wait_for_start) = mpsc::channel();
        thread::scope(|scope| {
            let runner = scope.spawn(move || {
                turns.sync(request(Scope::Full), WANTED, || {
                    started.send(()).expect("started");
                    wait_for_joiners(turns, JOINERS);
                    work()
                })
            });
            wait_for_start.recv().expect("the sync starts");
            let joiners: Vec<_> = (0..JOINERS)
                .map(|_| {
                    scope.spawn(|| {
                        turns.sync(request(Scope::Full), WANTED, || {
                            panic!("must join, not run")
                        })
                    })
                })
                .collect();
            let mut outcomes: Vec<Outcome> = joiners
                .into_iter()
                .map(|joiner| joiner.join().expect("joiner"))
                .collect();
            outcomes.extend(runner.join().ok());
            outcomes
        })
    }

    #[test]
    fn joiners_get_the_outcome_of_the_running_sync() {
        let turns = Turns::default();
        let failure = ErrorBody::new(error_code::SYNC_CAP_EXCEEDED, "too many");

        let summaries = joined_outcomes(&turns, || Ok(json!({"added": 1})));
        assert_eq!(summaries, vec![Ok(json!({"added": 1})); 4]);

        let failures = joined_outcomes(&turns, || Err(failure.clone()));
        assert_eq!(failures, vec![Err(failure); 4]);
    }

    #[test]
    fn joiners_of_a_sync_that_panics_get_an_error_and_the_next_one_runs() {
        let turns = Turns::default();

        let outcomes = joined_outcomes(&turns, || panic!("on purpose"));

        assert_eq!(outcomes.len(), 3, "the runner itself has no outcome");
        for outcome in outcomes {
            assert_eq!(outcome.expect_err("no result").code, error_code::INTERNAL);
        }
        let next = turns.sync(request(Scope::Full), WANTED, || Ok(json!(2)));
        assert_eq!(next, Ok(json!(2)));
    }

    #[test]
    fn other_work_never_overlaps_and_is_never_joined() {
        let turns = &Turns::default();
        let running = AtomicU32::new(0);
        let runs = AtomicU32::new(0);
        let work = &|| {
            assert_eq!(running.fetch_add(1, Ordering::SeqCst), 0, "overlap");
            thread::sleep(Duration::from_millis(5));
            running.fetch_sub(1, Ordering::SeqCst);
            runs.fetch_add(1, Ordering::SeqCst);
            Ok(Value::Null)
        };
        let changed_config = Config {
            excludes: vec!["**/new/**".to_string()],
            ..Config::default()
        };

        thread::scope(|scope| {
            for sync_scope in [Scope::Full, Scope::Local, Scope::Remote] {
                scope.spawn(move || turns.sync(request(sync_scope), WANTED, work));
            }
            let after_a_change = SyncRequest {
                scope: Scope::Full,
                prune_local: false,
                config: changed_config,
            };
            scope.spawn(|| turns.sync(after_a_change, WANTED, work));
            for _ in 0..2 {
                scope.spawn(|| turns.alone(None, &|| true, work));
            }
        });

        assert_eq!(runs.into_inner(), 6);
    }

    #[test]
    fn work_that_nobody_wants_any_more_does_not_start() {
        let turns = Turns::default();

        let outcome = turns.alone(None, &|| false, || panic!("must not start"));

        assert_eq!(outcome.expect_err("no result").code, error_code::CANCELLED);
        assert_eq!(turns.alone(None, &|| true, || Ok(json!(1))), Ok(json!(1)));
    }

    /// Whoever asks for pruning must get it, as long as they wait for it, and nobody else may.
    #[test]
    fn sync_that_prunes_is_never_joined_and_joins_none() {
        for (runs_first, comes_second) in [(false, true), (true, false), (true, true)] {
            for scope in [Scope::Full, Scope::Remote] {
                let turns = &Turns::default();
                let pruning = |prune_local| SyncRequest {
                    prune_local,
                    ..request(scope)
                };
                let (started, wait_for_start) = mpsc::channel();
                thread::scope(|threads| {
                    let first = threads.spawn(move || {
                        turns.sync(pruning(runs_first), WANTED, || {
                            started.send(()).expect("started");
                            let deadline = Instant::now() + HANG;
                            while turns.queue().waiting == 0 {
                                assert!(Instant::now() < deadline, "the second one has joined");
                                thread::sleep(Duration::from_millis(1));
                            }
                            Ok(json!(runs_first))
                        })
                    });
                    wait_for_start.recv().expect("start");

                    let second =
                        turns.sync(pruning(comes_second), WANTED, || Ok(json!(comes_second)));

                    assert_eq!(second, Ok(json!(comes_second)));
                    assert_eq!(first.join().expect("first"), Ok(json!(runs_first)));
                });
            }
        }
    }

    #[test]
    fn sync_that_nobody_wants_any_more_does_not_start_and_does_not_count() {
        let turns = Turns::default();

        let outcome = turns.sync(request(Scope::Full), &|| false, || panic!("must not start"));

        assert_eq!(outcome.expect_err("no result").code, error_code::CANCELLED);
        assert_eq!(turns.full_syncs(), 0);
        let next = turns.sync(request(Scope::Full), WANTED, || Ok(json!(1)));
        assert_eq!(next, Ok(json!(1)));
    }

    #[test]
    fn only_work_that_syncs_shows_as_a_running_sync() {
        let turns = Turns::default();
        let look = || Ok(json!(turns.running_sync().map(|run| run.scope)));
        let wanted = &|| true;

        assert_eq!(turns.running_sync(), None);
        for (scope, name) in [
            (Scope::Full, "full"),
            (Scope::Local, "local"),
            (Scope::Remote, "remote"),
        ] {
            assert_eq!(turns.sync(request(scope), WANTED, look), Ok(json!(name)));
        }
        let adds_a_root = turns.alone(Some(Scope::Local), wanted, look);
        assert_eq!(adds_a_root, Ok(json!("local")));
        assert_eq!(turns.alone(None, wanted, look), Ok(Value::Null));
        assert_eq!(turns.running_sync(), None);
    }

    #[test]
    fn closing_refuses_whoever_waits_and_lets_the_running_work_end() {
        let turns = Turns::default();
        let (started, wait_for_start) = mpsc::channel();
        let (end, wait_for_end) = mpsc::channel();
        thread::scope(|scope| {
            let turns = &turns;
            let running = scope.spawn(move || {
                turns.alone(None, &|| true, || {
                    started.send(()).expect("started");
                    wait_for_end.recv().expect("end");
                    Ok(Value::Null)
                })
            });
            wait_for_start.recv().expect("start");
            let waiting = scope.spawn(|| turns.alone(None, &|| true, || panic!("must not start")));

            turns.close();

            let refused = waiting.join().expect("waiting").expect_err("refused");
            assert_eq!(refused.code, error_code::STOPPING);
            end.send(()).expect("still running");
            assert_eq!(running.join().expect("running"), Ok(Value::Null));
        });
    }

    #[test]
    fn background_sync_goes_on_until_somebody_else_wants_a_turn() {
        let turns = &Turns::default();
        let (started, wait_for_start) = mpsc::channel();
        thread::scope(|scope| {
            let background = scope.spawn(move || {
                turns.sync_in_background(|may_go_on| {
                    assert!(may_go_on());
                    assert_eq!(turns.running_sync().expect("running").scope, "full");
                    started.send(()).expect("started");
                    let deadline = Instant::now() + HANG;
                    while may_go_on() {
                        assert!(Instant::now() < deadline, "nobody waits");
                        thread::sleep(Duration::from_millis(1));
                    }
                    Err(ErrorBody::cancelled())
                })
            });
            wait_for_start.recv().expect("start");

            // One that a user asks for does not join it.
            let of_user = turns.sync(request(Scope::Full), WANTED, || Ok(json!("of the user")));

            assert_eq!(of_user, Ok(json!("of the user")));
            let made_way = background.join().expect("background");
            assert_eq!(made_way.expect_err("no result").code, error_code::CANCELLED);
        });
        assert_eq!(turns.full_syncs(), 1, "the one of the user");
        let undisturbed = turns.sync_in_background(|may_go_on| Ok(json!(may_go_on())));
        assert_eq!(undisturbed, Ok(json!(true)));
        assert_eq!(turns.full_syncs(), 2);
    }

    #[test]
    fn background_sync_is_not_needed_after_the_one_of_a_user() {
        let turns = &Turns::default();
        let (started, wait_for_start) = mpsc::channel();
        thread::scope(|scope| {
            scope.spawn(move || {
                turns.sync(request(Scope::Full), WANTED, || {
                    started.send(()).expect("started");
                    // Long enough for the other one to wait; if it is late, it proves nothing.
                    thread::sleep(Duration::from_millis(100));
                    Ok(Value::Null)
                })
            });
            wait_for_start.recv().expect("start");
            let outcome = turns.sync_in_background(|_| panic!("must not start"));
            assert_eq!(outcome.expect_err("late").code, error_code::CANCELLED);
        });
    }

    #[test]
    fn background_sync_ends_and_starts_no_more_once_closed() {
        let turns = Turns::default();
        let outcome = turns.sync_in_background(|may_go_on| {
            turns.close();
            Ok(json!(may_go_on()))
        });
        assert_eq!(outcome, Ok(json!(false)));

        let refused = turns.sync_in_background(|_| panic!("must not start"));

        assert_eq!(refused.expect_err("closed").code, error_code::STOPPING);
    }

    #[test]
    fn failed_full_syncs_count_and_others_do_not() {
        let turns = Turns::default();
        let fail = || Err(ErrorBody::new(error_code::INTERNAL, "disk full"));

        turns
            .sync(request(Scope::Full), WANTED, fail)
            .expect_err("the failure");
        turns
            .sync(request(Scope::Local), WANTED, || Ok(Value::Null))
            .expect("local");

        assert_eq!(turns.full_syncs(), 1);
    }

    /// Other threads start the next sync as soon as they can.
    #[test]
    fn syncs_are_told_one_after_the_other_with_their_outcome() {
        const THREADS: usize = 40;
        // Only from the second one on do the threads meet at the end of a sync.
        const ROUNDS: usize = 50;
        let events = Arc::new(Events::default());
        let (stream, _client) = std::os::unix::net::UnixStream::pair().expect("pair");
        let subscription = events
            .subscribe(&Arc::new(stream), 1, usize::MAX)
            .expect("subscribe");
        let turns = &Turns::new(events);
        thread::scope(|scope| {
            for number in 0..THREADS {
                scope.spawn(move || {
                    let kind = [Scope::Local, Scope::Remote][number % 2];
                    let wanted = &|| true;
                    for _ in 0..ROUNDS {
                        match number % 4 {
                            0 | 1 => turns.alone(Some(kind), wanted, || Ok(Value::Null)),
                            2 => turns.alone(Some(kind), wanted, || Err(ErrorBody::stopping())),
                            _ => turns.alone(None, wanted, || Ok(Value::Null)),
                        }
                        .ok();
                    }
                });
            }
        });
        let unwanted = turns.alone(Some(Scope::Local), &|| false, || panic!("must not start"));
        unwanted.expect_err("not wanted");

        let next = || match subscription.next(Duration::ZERO) {
            crate::events::Next::Send { line, .. } => {
                Some(serde_json::from_slice::<Event>(&line).expect("event"))
            }
            _ => None,
        };
        let mut outcomes = Vec::new();
        while let Some(started) = next() {
            let finished = next().expect("every sync ends");
            assert_eq!(started.event, event::SYNC_STARTED);
            assert_eq!(finished.event, event::SYNC_FINISHED);
            assert_eq!(started.scope, finished.scope);
            outcomes.push((started.scope.expect("scope"), finished.ok.expect("ok")));
        }
        for expected in [("local", true), ("remote", true), ("local", false)] {
            let count = outcomes
                .iter()
                .filter(|(scope, ok)| (scope.as_str(), *ok) == expected)
                .count();
            assert_eq!(count, THREADS / 4 * ROUNDS, "{expected:?}");
        }
        assert_eq!(outcomes.len(), 3 * THREADS / 4 * ROUNDS);
    }

    #[test]
    fn sync_told_as_finished_no_longer_shows_as_running() {
        let events = Arc::new(Events::default());
        let (stream, _client) = std::os::unix::net::UnixStream::pair().expect("pair");
        let subscription = events
            .subscribe(&Arc::new(stream), 1, usize::MAX)
            .expect("subscribe");
        let turns = &Turns::new(events);
        for _ in 0..100 {
            thread::scope(|scope| {
                scope.spawn(|| turns.alone(Some(Scope::Local), &|| true, || Ok(Value::Null)));
                for expected in [event::SYNC_STARTED, event::SYNC_FINISHED] {
                    let crate::events::Next::Send { line, .. } =
                        subscription.next(Duration::from_secs(20))
                    else {
                        panic!("no event");
                    };
                    let told: Event = serde_json::from_slice(&line).expect("event");
                    assert_eq!(told.event, expected);
                }
                assert_eq!(turns.running_sync(), None);
            });
        }
    }

    #[test]
    fn sync_that_panics_is_told_as_failed() {
        let events = Arc::new(Events::default());
        let (stream, _client) = std::os::unix::net::UnixStream::pair().expect("pair");
        let subscription = events
            .subscribe(&Arc::new(stream), 1, usize::MAX)
            .expect("subscribe");
        let turns = Turns::new(events);

        joined_outcomes(&turns, || panic!("on purpose"));

        let mut last = None;
        while let crate::events::Next::Send { line, .. } = subscription.next(Duration::ZERO) {
            last = Some(serde_json::from_slice::<Event>(&line).expect("event"));
        }
        let last = last.expect("events");
        assert_eq!(
            (last.event.as_str(), last.ok),
            (event::SYNC_FINISHED, Some(false))
        );
    }
}
