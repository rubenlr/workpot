//! Tells the connections that subscribed what changes, without ever waiting for one of them.

use crate::protocol::{ErrorBody, Event, error_code, event};
use crate::server::unix_now;
use crate::wire::json_line;
use std::collections::VecDeque;
use std::io::Write;
use std::net::Shutdown as Direction;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use workpot_core::domain::{Change, RepoChange};

/// What an event takes in a queue beside its text, rounded up.
const QUEUE_ENTRY_BYTES: usize = 64;

/// One line for a client, shared by the queues of all subscribers.
type Line = Arc<[u8]>;

#[derive(Default)]
pub(crate) struct Events {
    publisher: Mutex<Publisher>,
}

#[derive(Default)]
struct Publisher {
    last_seq: u64,
    subscribers: Vec<Arc<Subscriber>>,
    is_closed: bool,
}

struct Subscriber {
    stream: Arc<UnixStream>,
    max_queued_bytes: usize,
    queue: Mutex<Queue>,
    changed: Condvar,
}

#[derive(Default)]
struct Queue {
    lines: VecDeque<(u64, Line)>,
    bytes: usize,
    /// Number of the last event that was dropped, until the client is told.
    lost_until: Option<u64>,
    is_closed: bool,
}

/// What a subscriber has to do next.
pub(crate) enum Next {
    Send {
        line: Line,
        seq: u64,
    },
    /// Nothing has happened for as long as it wanted to wait.
    Idle,
    Closed,
}

impl Events {
    fn publisher(&self) -> MutexGuard<'_, Publisher> {
        self.publisher
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Gives `event` its number and time. Only puts it into queues, so it returns at once.
    pub(crate) fn publish(&self, event: Event) {
        let mut publisher = self.publisher();
        if publisher.is_closed {
            return;
        }
        publisher.last_seq += 1;
        if publisher.subscribers.is_empty() {
            return;
        }
        let seq = publisher.last_seq;
        let line = to_line(event, seq);
        for subscriber in &publisher.subscribers {
            subscriber.push(seq, line.as_ref());
        }
    }

    pub(crate) fn publish_change(&self, change: Change) {
        self.publish(match change {
            Change::Catalog => Event::new(event::CATALOG_CHANGED),
            Change::Config => Event::new(event::CONFIG_CHANGED),
            Change::ConfigInvalid => Event::new(event::CONFIG_INVALID),
            Change::Repo { path, change } => {
                let name = match change {
                    RepoChange::Added => event::REPO_ADDED,
                    RepoChange::Removed => event::REPO_REMOVED,
                    RepoChange::Record => event::REPO_CHANGED,
                    RepoChange::Branches => event::BRANCH_CHANGED,
                    RepoChange::Worktrees => event::WORKTREE_CHANGED,
                };
                Event {
                    path: Some(path),
                    ..Event::new(name)
                }
            }
        });
    }

    /// From here on, `stream` gets every event, numbered from [`Subscription::seq`] on.
    pub(crate) fn subscribe(
        self: &Arc<Self>,
        stream: &Arc<UnixStream>,
        max_subscribers: usize,
        max_queued_bytes: usize,
    ) -> Result<Subscription, ErrorBody> {
        let mut publisher = self.publisher();
        if publisher.is_closed {
            return Err(ErrorBody::stopping());
        }
        publisher.drop_disconnected();
        if publisher.subscribers.len() >= max_subscribers {
            return Err(ErrorBody::new(
                error_code::TOO_MANY_SUBSCRIBERS,
                format!("the service already has {max_subscribers} subscribers"),
            ));
        }
        let subscriber = Arc::new(Subscriber {
            stream: Arc::clone(stream),
            max_queued_bytes,
            queue: Mutex::default(),
            changed: Condvar::new(),
        });
        publisher.subscribers.push(Arc::clone(&subscriber));
        Ok(Subscription {
            events: Arc::clone(self),
            subscriber,
            seq: publisher.last_seq,
        })
    }

    /// Disconnect all subscribers and take no new ones.
    pub(crate) fn close(&self) {
        let mut publisher = self.publisher();
        publisher.is_closed = true;
        for subscriber in publisher.subscribers.drain(..) {
            subscriber.close();
        }
    }
}

impl Publisher {
    /// Frees places at once. A client that starts again and again must not have to wait until a
    /// heartbeat fails.
    fn drop_disconnected(&mut self) {
        self.subscribers.retain(|subscriber| {
            let is_there = is_open(&subscriber.stream);
            if !is_there {
                subscriber.close();
            }
            is_there
        });
    }
}

impl Subscriber {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Without a `line`, the event counts as lost.
    fn push(&self, seq: u64, line: Option<&Line>) {
        let mut queue = self.queue();
        let bytes = line.map_or(0, queued_bytes);
        match line {
            Some(line) if queue.bytes + bytes <= self.max_queued_bytes => {
                queue.bytes += bytes;
                queue.lines.push_back((seq, Arc::clone(line)));
            }
            _ => {
                if queue.lost_until.is_none() {
                    log::warn!("a subscriber does not keep up and loses events");
                }
                *queue = Queue {
                    lost_until: Some(seq),
                    is_closed: queue.is_closed,
                    ..Queue::default()
                };
            }
        }
        self.changed.notify_one();
    }

    fn close(&self) {
        self.queue().is_closed = true;
        self.changed.notify_one();
        // Also ends the wait for a client that does not read. It may be gone already.
        if let Err(e) = self.stream.shutdown(Direction::Both) {
            log::debug!("could not shut down a subscriber: {e}");
        }
    }
}

/// The place of one connection among the subscribers. Ends when dropped.
pub(crate) struct Subscription {
    events: Arc<Events>,
    subscriber: Arc<Subscriber>,
    /// Number of the last event before the first one that this subscription gets.
    pub(crate) seq: u64,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.events
            .publisher()
            .subscribers
            .retain(|other| !Arc::ptr_eq(other, &self.subscriber));
    }
}

impl Subscription {
    /// Waits up to `timeout` for the next event.
    pub(crate) fn next(&self, timeout: Duration) -> Next {
        let deadline = Instant::now() + timeout;
        let mut queue = self.subscriber.queue();
        loop {
            if queue.is_closed {
                return Next::Closed;
            }
            if let Some(seq) = queue.lost_until.take() {
                // Without a line there would be no way to tell the client.
                return to_line(Event::new(event::LOST), seq)
                    .map_or(Next::Closed, |line| Next::Send { line, seq });
            }
            if let Some((seq, line)) = queue.lines.pop_front() {
                queue.bytes -= queued_bytes(&line);
                return Next::Send { line, seq };
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Next::Idle;
            }
            queue = self
                .subscriber
                .changed
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

fn queued_bytes(line: &Line) -> usize {
    line.len() + QUEUE_ENTRY_BYTES
}

/// `None` when it cannot be written as JSON, which is logged.
pub(crate) fn to_line(event: Event, seq: u64) -> Option<Line> {
    let event = Event {
        seq,
        time: unix_now(),
        ..event
    };
    json_line(&event)
        .inspect_err(|e| log::error!("cannot send the event {}: {e}", event.event))
        .ok()
        .map(Line::from)
}

/// Whether the client can still receive something. One that only ended its input can.
pub(crate) fn is_open(mut stream: &UnixStream) -> bool {
    // Sends nothing, but fails once the other end is closed.
    match stream.write(&[]) {
        Ok(sent) => sent == 0,
        Err(e) => e.kind() == std::io::ErrorKind::WouldBlock,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn pair() -> (UnixStream, UnixStream) {
        let (service, client) = UnixStream::pair().expect("pair");
        service.set_nonblocking(true).expect("nonblocking");
        (service, client)
    }

    #[test]
    fn only_a_client_that_closed_its_end_is_gone() {
        let (service, client) = pair();
        assert!(is_open(&service));

        while (&service).write(&[0; 4096]).is_ok() {}
        assert!(is_open(&service), "does not read, but is there");

        client.shutdown(Direction::Write).expect("end of input");
        assert!(is_open(&service), "still waits for the answer");

        drop(client);
        assert!(!is_open(&service));
    }

    const WAIT: Duration = Duration::from_millis(20);

    fn publish(events: &Events, count: usize) {
        for _ in 0..count {
            events.publish(Event::new(event::CATALOG_CHANGED));
        }
    }

    /// Number of the next event, and whether it says that some are lost.
    fn next(subscription: &Subscription) -> Option<(u64, bool)> {
        match subscription.next(WAIT) {
            Next::Send { line, seq } => {
                let event: Event = serde_json::from_slice(&line).expect("event");
                assert_eq!(event.seq, seq);
                Some((seq, event.event == event::LOST))
            }
            Next::Idle => None,
            Next::Closed => panic!("nobody closed it"),
        }
    }

    #[test]
    fn event_that_cannot_be_written_counts_as_lost() {
        use std::os::unix::ffi::OsStringExt;

        let events = Arc::new(Events::default());
        let (service, _client) = pair();
        let subscription = events
            .subscribe(&Arc::new(service), 1, usize::MAX)
            .expect("subscribe");
        events.publish(Event {
            path: Some(OsString::from_vec(vec![b'/', 0xff]).into()),
            ..Event::new(event::REPO_ADDED)
        });
        assert_eq!(next(&subscription), Some((1, true)));
    }

    #[test]
    fn a_queue_takes_no_more_memory_than_it_may() {
        const MAX: usize = 10_000;
        let events = Arc::new(Events::default());
        let (service, _client) = pair();
        let stream = Arc::new(service);
        publish(&events, 3);
        let subscription = events.subscribe(&stream, 1, MAX).expect("subscribe");
        assert_eq!(subscription.seq, 3);

        for _ in 0..1000 {
            publish(&events, 1);
            let queue = subscription.subscriber.queue();
            let held: usize = queue.lines.iter().map(|(_, line)| queued_bytes(line)).sum();
            assert_eq!(queue.bytes, held);
            assert!(held <= MAX, "{held}");
        }

        let (lost_until, is_lost) = next(&subscription).expect("event");
        assert!(is_lost && lost_until < 1003, "{lost_until}");
        for seq in lost_until + 1..=1003 {
            assert_eq!(next(&subscription), Some((seq, false)));
        }
        assert_eq!(next(&subscription), None);
        assert_eq!(subscription.subscriber.queue().bytes, 0);
    }

    #[test]
    fn an_event_that_never_fits_is_lost_and_not_forgotten() {
        let events = Arc::new(Events::default());
        let (service, _client) = pair();
        let subscription = events
            .subscribe(&Arc::new(service), 1, 10)
            .expect("subscribe");

        publish(&events, 2);

        assert_eq!(next(&subscription), Some((2, true)));
        assert_eq!(next(&subscription), None);
    }

    #[test]
    fn closing_wakes_whoever_waits_and_takes_nobody_new() {
        let events = Arc::new(Events::default());
        let (service, _client) = pair();
        let stream = Arc::new(service);
        let subscription = events.subscribe(&stream, 1, 1000).expect("subscribe");
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| subscription.next(Duration::from_secs(60)));
            events.close();
            assert!(matches!(waiting.join().expect("waiting"), Next::Closed));
        });

        let refused = events.subscribe(&stream, 1, 1000).err().expect("refused");
        assert_eq!(refused.code, error_code::STOPPING);
    }
}
