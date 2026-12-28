//! Ctrl-C and `SIGTERM` while a branch is changed: the command has to finish what it is doing, or
//! take it back, and say what happened. Git in a session of its own would go on without it.

use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::{flag, low_level};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

pub struct Interrupts {
    /// Whether a signal ends the process at once.
    at_once: Arc<AtomicBool>,
    /// The signal that was held back. 0 when there was none.
    caught: Arc<AtomicUsize>,
}

impl Interrupts {
    /// # Errors
    ///
    /// When the signals cannot be watched.
    pub fn watch() -> io::Result<Self> {
        let at_once = Arc::new(AtomicBool::new(true));
        let caught = Arc::new(AtomicUsize::new(0));
        for signal in [SIGINT, SIGTERM] {
            // The order counts: the first looks at the flag before the last one sets it.
            flag::register_conditional_default(signal, Arc::clone(&at_once))?;
            flag::register_usize(signal, Arc::clone(&caught), signal.unsigned_abs() as usize)?;
            // A second signal does not wait, for example for a hook that hangs.
            flag::register(signal, Arc::clone(&at_once))?;
        }
        Ok(Self { at_once, caught })
    }

    /// Whether a signal was held back.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.caught.load(Ordering::SeqCst) != 0
    }

    /// Run `work`, and act only after it on a signal that arrives meanwhile.
    pub fn held_back<T>(&self, work: impl FnOnce() -> T) -> T {
        self.at_once.store(false, Ordering::SeqCst);
        let done = work();
        self.at_once.store(true, Ordering::SeqCst);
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
