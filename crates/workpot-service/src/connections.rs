use std::collections::HashMap;
use std::net::Shutdown as Direction;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// Connections beyond the limit that may still stop the service. Without them, clients that only
/// stay connected could keep the user from stopping it.
const SPARE_CONNECTIONS: usize = 4;

/// The open connections, so that a stopping service can reach their blocked threads.
#[derive(Default)]
pub(crate) struct Connections {
    registry: Mutex<Registry>,
    closed: Condvar,
}

#[derive(Default)]
struct Registry {
    next_key: u64,
    open: HashMap<u64, (Arc<UnixStream>, Place)>,
}

/// What a connection counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Place {
    Ordinary,
    /// Beyond the limit; see [`SPARE_CONNECTIONS`].
    Spare,
    /// Has a limit of its own in [`Events`](crate::events::Events).
    Subscriber,
}

impl Registry {
    fn count(&self, place: Place) -> usize {
        self.open.values().filter(|(_, own)| *own == place).count()
    }
}

impl Connections {
    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the key for [`Self::remove`], or `None` when `max` connections are open and the
    /// spare ones too.
    pub(crate) fn add(&self, stream: &Arc<UnixStream>, max: usize) -> Option<(u64, Place)> {
        let mut registry = self.registry();
        let place = if registry.count(Place::Ordinary) < max {
            Place::Ordinary
        } else if registry.count(Place::Spare) < SPARE_CONNECTIONS {
            Place::Spare
        } else {
            return None;
        };
        let key = registry.next_key;
        registry.next_key += 1;
        registry.open.insert(key, (Arc::clone(stream), place));
        Some((key, place))
    }

    /// Its place becomes free for others.
    pub(crate) fn count_as_subscriber(&self, key: u64) {
        if let Some((_, place)) = self.registry().open.get_mut(&key) {
            *place = Place::Subscriber;
        }
    }

    pub(crate) fn remove(&self, key: u64) {
        self.registry().open.remove(&key);
        self.closed.notify_all();
    }

    /// `Read` ends the wait for the next request and still lets a response out; `Write` then
    /// also ends the wait for a client that does not read its response.
    pub(crate) fn shut_down_all(&self, direction: Direction) {
        for (stream, _) in self.registry().open.values() {
            // The client may have disconnected by itself.
            if let Err(e) = stream.shutdown(direction) {
                log::debug!("could not shut down a connection: {e}");
            }
        }
    }

    /// Returns `false` when connections are still open after `timeout`.
    pub(crate) fn wait_until_closed(&self, timeout: Duration) -> bool {
        let (registry, _) = self
            .closed
            .wait_timeout_while(self.registry(), timeout, |registry| {
                !registry.open.is_empty()
            })
            .unwrap_or_else(PoisonError::into_inner);
        registry.open.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spare_places_are_few_and_subscribers_take_no_ordinary_one() {
        let connections = Connections::default();
        let stream = Arc::new(UnixStream::pair().expect("pair").0);
        let add = || connections.add(&stream, 1);

        let (first, place) = add().expect("place");
        assert_eq!(place, Place::Ordinary);
        for _ in 0..SPARE_CONNECTIONS {
            assert_eq!(add().expect("spare place").1, Place::Spare);
        }
        assert_eq!(add(), None);

        connections.count_as_subscriber(first);
        assert_eq!(add().expect("free again").1, Place::Ordinary);
        assert_eq!(add(), None);
    }
}
