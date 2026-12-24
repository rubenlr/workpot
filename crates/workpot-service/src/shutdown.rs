use crate::error::{ServiceError, io_error};
use rustix::event::{PollFd, PollFlags};
use signal_hook::consts::{SIGINT, SIGTERM};
use std::io::{self, ErrorKind, Write};
use std::os::unix::net::UnixStream;

/// Asks a server to stop. Works before the server runs, so a signal during startup is not lost.
///
/// Backed by a socket pair, because a signal handler may only do a few things and writing to a
/// file descriptor is one of them. The byte is never read: once triggered, always triggered.
#[derive(Debug)]
pub struct Shutdown {
    trigger: UnixStream,
    triggered: UnixStream,
}

impl Shutdown {
    pub fn new() -> Result<Self, ServiceError> {
        let create = || -> io::Result<Self> {
            let (trigger, triggered) = UnixStream::pair()?;
            trigger.set_nonblocking(true)?;
            Ok(Self { trigger, triggered })
        };
        create().map_err(io_error("could not create the shutdown channel"))
    }

    /// Trigger on SIGTERM and SIGINT, for the rest of the process's life.
    pub fn trigger_on_signals(&self) -> Result<(), ServiceError> {
        for signal in [SIGTERM, SIGINT] {
            self.trigger
                .try_clone()
                .and_then(|trigger| signal_hook::low_level::pipe::register(signal, trigger))
                .map_err(io_error("could not handle termination signals"))?;
        }
        Ok(())
    }

    pub fn trigger(&self) {
        match (&self.trigger).write(&[1]) {
            Ok(_) => {}
            // A full buffer means that it was triggered already.
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) => log::error!("could not trigger the shutdown: {e}"),
        }
    }

    /// Becomes readable once triggered.
    pub(crate) fn poll_fd(&self) -> PollFd<'_> {
        PollFd::new(&self.triggered, PollFlags::IN)
    }
}
