//! Ctrl-C, `SIGTERM` and a closed terminal (`SIGHUP`) while a branch is changed: the command has
//! to finish what it is doing, or take it back, and say what happened. Git in a session of its
//! own would go on without it.

use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::{flag, low_level};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub struct Interrupts {
    /// Whether Ctrl-C or `SIGTERM` ends the process at once.
    at_once: Arc<AtomicBool>,
    /// As `at_once` for `SIGHUP`, which only [`Self::held_back`] changes: a terminal that is
    /// closed can send it twice, from the system and from the shell.
    hangup_at_once: Arc<AtomicBool>,
    /// The signal that was held back. 0 when there was none.
    caught: Arc<AtomicUsize>,
}

impl Interrupts {
    /// A signal that the process was started to ignore, as with `nohup`, stays ignored, also
    /// for the programs that it starts.
    ///
    /// # Errors
    ///
    /// When the signals cannot be watched.
    pub fn watch() -> io::Result<Self> {
        let at_once = Arc::new(AtomicBool::new(true));
        let hangup_at_once = Arc::new(AtomicBool::new(true));
        let caught = Arc::new(AtomicUsize::new(0));
        for signal in [SIGINT, SIGTERM, SIGHUP] {
            if ignored(signal)? {
                continue;
            }
            let ends = if signal == SIGHUP {
                &hangup_at_once
            } else {
                &at_once
            };
            // The order counts: the first looks at the flag before the last one sets it.
            flag::register_conditional_default(signal, Arc::clone(ends))?;
            flag::register_usize(signal, Arc::clone(&caught), signal.unsigned_abs() as usize)?;
            // A second signal does not wait, for example for a hook that hangs.
            if signal != SIGHUP {
                flag::register(signal, Arc::clone(&at_once))?;
            }
        }
        Ok(Self {
            at_once,
            hangup_at_once,
            caught,
        })
    }

    /// Whether a signal was held back.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.caught.load(Ordering::SeqCst) != 0
    }

    /// Run `work`, and act only after it on a signal that arrives meanwhile.
    pub fn held_back<T>(&self, work: impl FnOnce() -> T) -> T {
        for flag in [&self.at_once, &self.hangup_at_once] {
            flag.store(false, Ordering::SeqCst);
        }
        let done = work();
        for flag in [&self.at_once, &self.hangup_at_once] {
            flag.store(true, Ordering::SeqCst);
        }
        let caught = self.caught.load(Ordering::SeqCst);
        if let Ok(signal) = i32::try_from(caught)
            && signal != 0
            && let Err(e) = low_level::emulate_default_handler(signal)
        {
            log::error!("cannot end after signal {signal}: {e}");
        }
        done
    }
}

/// Whether the process ignores `signal`.
fn ignored(signal: i32) -> io::Result<bool> {
    // SAFETY: all zeroes is a value of this C struct, and with no new action `sigaction` only
    // writes the present one into it.
    let (result, present) = unsafe {
        let mut present: libc::sigaction = std::mem::zeroed();
        let result = libc::sigaction(signal, std::ptr::null(), &raw mut present);
        (result, present)
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(present.sa_sigaction == libc::SIG_IGN)
}
