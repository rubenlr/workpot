use super::{Client, ClientError, invalid_response};
use crate::protocol::{Empty, Event, PROTOCOL_VERSION, Subscribed, method};
use std::time::Duration;

/// A connection on which the service tells what changes.
///
/// To miss nothing, read the state only after [`Client::subscribe`] has returned, with another
/// [`Client`]. What changes after that comes as an event.
#[derive(Debug)]
pub struct EventStream {
    client: Client,
    first: Subscribed,
}

impl Client {
    pub fn subscribe(mut self) -> Result<EventStream, ClientError> {
        let timeout = Some(super::QUICK_REPLY);
        let first = self.call(
            method::EVENTS_SUBSCRIBE,
            &Empty {},
            PROTOCOL_VERSION,
            timeout,
        )?;
        Ok(EventStream {
            client: self,
            first,
        })
    }
}

impl EventStream {
    /// Number of the last event before the stream.
    pub fn first_seq(&self) -> u64 {
        self.first.seq
    }

    /// The next event, heartbeats included. After [`ClientError::TimedOut`] the stream goes on.
    pub fn next_event(&mut self, timeout: Duration) -> Result<Event, ClientError> {
        let line = self.client.next_line(Some(timeout))?;
        serde_json::from_slice(&line).map_err(invalid_response)
    }
}
