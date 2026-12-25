//! Line reading and writing on a non-blocking socket, with a size limit and time limits.
//!
//! Waiting goes through `poll` and not through `SO_RCVTIMEO`: macOS refuses to set that option
//! once the peer has disconnected, even when its last request is still unread.

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::Errno;
use serde::Serialize;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use thiserror::Error;

const READ_CHUNK_BYTES: usize = 16 * 1024;

#[derive(Debug, Error)]
pub(crate) enum LineError {
    #[error("line is longer than {0} bytes")]
    TooLong(usize),
    #[error("disconnected in the middle of a line")]
    Truncated,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// `value` as one line, with its newline. JSON escapes any newline inside.
pub(crate) fn json_line(value: &impl Serialize) -> serde_json::Result<Vec<u8>> {
    let mut line = serde_json::to_vec(value)?;
    line.push(b'\n');
    Ok(line)
}

/// Splits the bytes of a stream into lines. Holds at most the line limit plus one chunk.
///
/// Keep it as long as the stream: it also holds what came together with the last line.
#[derive(Debug)]
pub(crate) struct LineReader {
    max_line: usize,
    /// Received and not yet returned.
    pending: Vec<u8>,
}

impl LineReader {
    pub(crate) fn new(max_line: usize) -> Self {
        Self {
            max_line,
            pending: Vec::new(),
        }
    }

    /// Next line without its newline, or `None` when the peer closed between two lines.
    ///
    /// `stream` must be non-blocking, and the same one in every call. `timeout` covers the whole
    /// line, so sending single bytes does not extend it.
    pub(crate) fn next_line(
        &mut self,
        stream: &UnixStream,
        timeout: Option<Duration>,
    ) -> Result<Option<Vec<u8>>, LineError> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut searched = 0;
        loop {
            let newline = self.pending[searched..].iter().position(|b| *b == b'\n');
            let line_length = newline.map_or(self.pending.len(), |at| searched + at);
            if line_length > self.max_line {
                return Err(LineError::TooLong(self.max_line));
            }
            if newline.is_some() {
                return Ok(Some(self.take_line(line_length)));
            }
            searched = line_length;
            if self.receive(stream, deadline)? == 0 {
                return if self.pending.is_empty() {
                    Ok(None)
                } else {
                    Err(LineError::Truncated)
                };
            }
        }
    }

    fn take_line(&mut self, length: usize) -> Vec<u8> {
        let rest = self.pending.split_off(length + 1);
        let mut line = std::mem::replace(&mut self.pending, rest);
        line.truncate(length);
        line
    }

    fn receive(&mut self, mut stream: &UnixStream, deadline: Option<Instant>) -> io::Result<usize> {
        let mut chunk = [0; READ_CHUNK_BYTES];
        loop {
            match stream.read(&mut chunk) {
                Ok(n) => {
                    self.pending.extend_from_slice(&chunk[..n]);
                    return Ok(n);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    wait_until(stream, PollFlags::IN, deadline)?;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
    }
}

/// Write everything. Fails with `TimedOut` when the peer takes nothing for `stall_timeout`.
///
/// `stream` must be non-blocking.
pub(crate) fn write_all(
    mut stream: &UnixStream,
    mut bytes: &[u8],
    stall_timeout: Duration,
) -> io::Result<()> {
    while !bytes.is_empty() {
        match stream.write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                wait_until(stream, PollFlags::OUT, Some(Instant::now() + stall_timeout))?;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn wait_until(stream: &UnixStream, ready: PollFlags, deadline: Option<Instant>) -> io::Result<()> {
    loop {
        let remaining = match deadline {
            Some(deadline) => Some(
                deadline
                    .checked_duration_since(Instant::now())
                    .and_then(|left| Timespec::try_from(left).ok())
                    .ok_or(ErrorKind::TimedOut)?,
            ),
            None => None,
        };
        match poll(&mut [PollFd::new(stream, ready)], remaining.as_ref()) {
            Ok(0) => return Err(ErrorKind::TimedOut.into()),
            Ok(_) => return Ok(()),
            Err(Errno::INTR) => {}
            Err(e) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: Option<Duration> = Some(Duration::from_millis(50));

    fn pair() -> (UnixStream, UnixStream) {
        let (ours, theirs) = UnixStream::pair().expect("pair");
        ours.set_nonblocking(true).expect("nonblocking");
        (ours, theirs)
    }

    #[test]
    fn splits_pipelined_lines_and_reports_the_end() {
        let (ours, mut theirs) = pair();
        theirs.write_all(b"one\n\ntwo\n").expect("write");
        drop(theirs);

        let mut lines = LineReader::new(10);
        for expected in ["one", "", "two"] {
            let line = lines.next_line(&ours, SHORT).expect("read").expect("line");
            assert_eq!(line, expected.as_bytes());
        }
        assert!(lines.next_line(&ours, SHORT).expect("end").is_none());
    }

    #[test]
    fn a_line_may_be_exactly_as_long_as_the_limit() {
        let (ours, mut theirs) = pair();
        theirs.write_all(b"12345\n123456\n").expect("write");

        let mut lines = LineReader::new(5);
        assert_eq!(
            lines.next_line(&ours, SHORT).expect("read").as_deref(),
            Some(&b"12345"[..])
        );
        assert!(matches!(
            lines.next_line(&ours, SHORT),
            Err(LineError::TooLong(5))
        ));
    }

    #[test]
    fn a_long_line_is_refused_before_it_ends() {
        let (ours, mut theirs) = pair();
        theirs.write_all(b"123456").expect("write");

        assert!(matches!(
            LineReader::new(5).next_line(&ours, None),
            Err(LineError::TooLong(5))
        ));
    }

    #[test]
    fn half_a_line_is_truncated_on_close_and_times_out_when_open() {
        let (ours, mut theirs) = pair();
        theirs.write_all(b"half").expect("write");
        let mut lines = LineReader::new(10);

        let Err(LineError::Io(e)) = lines.next_line(&ours, SHORT) else {
            panic!("expected a timeout");
        };
        assert_eq!(e.kind(), ErrorKind::TimedOut);

        drop(theirs);
        assert!(matches!(
            lines.next_line(&ours, SHORT),
            Err(LineError::Truncated)
        ));
    }

    #[test]
    fn writing_to_a_peer_that_never_reads_times_out() {
        let (ours, _theirs) = pair();
        let error = write_all(
            &ours,
            &vec![b'x'; 8 * 1024 * 1024],
            Duration::from_millis(50),
        )
        .expect_err("stalled");
        assert_eq!(error.kind(), ErrorKind::TimedOut);
    }
}
