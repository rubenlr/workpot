use crate::client::{Client, ClientError};
use crate::error::ServiceError;
use crate::lock::ServiceLock;
use crate::server::Server;
use crate::shutdown::Shutdown;
use crate::socket::check_path;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::AppState;
use workpot_core::infra::paths;

/// How long to wait for a service that holds the lock without answering: it is starting or
/// stopping. Longer than a stopping service takes to give up on running requests.
const TRANSITION_TIMEOUT: Duration = Duration::from_secs(10);

const RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// What to do when another service already serves the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenLocked {
    /// Wait and take over. A supervisor would otherwise restart the service in a loop.
    Wait,
    /// Return once the other service answers; it is as good. Take over if it is just stopping.
    Return,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    WasNotRunning,
}

/// Run the service for the user's catalog until it is asked to stop.
pub fn serve(when_locked: WhenLocked) -> Result<(), ServiceError> {
    let socket_path = paths::service_socket_file()?;
    // Before waiting, or the mistake would only show when the other service ends.
    check_path(&socket_path)?;

    let lock_path = paths::service_lock_file()?;
    let Some(lock) = acquire_lock(&lock_path, &socket_path, when_locked)? else {
        return Ok(());
    };
    // Not before the lock: a waiting service has nothing to clean up, so signals just end it.
    let shutdown = Arc::new(Shutdown::new()?);
    shutdown.trigger_on_signals()?;

    // Listen last, so that an answer means that the catalog is open.
    let state = AppState::open()?;
    let server = Server::bind(&socket_path, state, lock, shutdown)?;
    log::info!(
        "workpot service {} listens on {}",
        crate::version(),
        socket_path.display()
    );
    server.run()
}

fn acquire_lock(
    lock_path: &Path,
    socket_path: &Path,
    when_locked: WhenLocked,
) -> Result<Option<ServiceLock>, ServiceError> {
    if let Some(lock) = ServiceLock::try_acquire(lock_path)? {
        return Ok(Some(lock));
    }
    match when_locked {
        WhenLocked::Return => take_over_unless_running(lock_path, socket_path),
        WhenLocked::Wait => {
            log::info!("another workpot service is running; waiting to take over");
            ServiceLock::acquire(lock_path).map(Some)
        }
    }
}

/// A held lock alone does not mean that there is a service to use: it may be stopping.
fn take_over_unless_running(
    lock_path: &Path,
    socket_path: &Path,
) -> Result<Option<ServiceLock>, ServiceError> {
    let deadline = Instant::now() + TRANSITION_TIMEOUT;
    while Instant::now() < deadline {
        if answers(socket_path) {
            log::info!("another workpot service is running");
            return Ok(None);
        }
        thread::sleep(RETRY_INTERVAL);
        if let Some(lock) = ServiceLock::try_acquire(lock_path)? {
            return Ok(Some(lock));
        }
    }
    log::warn!(
        "another workpot service holds {} but does not answer on {}",
        lock_path.display(),
        socket_path.display()
    );
    Ok(None)
}

fn answers(socket_path: &Path) -> bool {
    let hello = Client::connect(socket_path).and_then(|mut client| client.hello());
    // An error from the service, such as another protocol, is an answer too.
    matches!(hello, Ok(_) | Err(ClientError::Service(_)))
}

/// Stop the service of the user's catalog and wait until it has released the database.
pub fn stop() -> Result<StopOutcome, ServiceError> {
    stop_service(&paths::service_socket_file()?, &paths::service_lock_file()?)
}

fn stop_service(socket_path: &Path, lock_path: &Path) -> Result<StopOutcome, ServiceError> {
    let deadline = Instant::now() + TRANSITION_TIMEOUT;
    let mut outcome = StopOutcome::WasNotRunning;
    let mut is_stopping = false;
    loop {
        match Client::connect(socket_path) {
            // The one that was stopping has ended, and a waiting one took over.
            Ok(_) if is_stopping => return Ok(StopOutcome::Stopped),
            Ok(client) => match client.shut_down() {
                // Somebody else stopped it at the same moment.
                Err(ClientError::Disconnected) => is_stopping = true,
                stopped => return Ok(stopped.map(|()| StopOutcome::Stopped)?),
            },
            Err(ClientError::Disconnected) => is_stopping = true,
            Err(ClientError::NotRunning(_)) if ServiceLock::is_held(lock_path)? => {}
            Err(ClientError::NotRunning(_)) => return Ok(outcome),
            Err(e) => return Err(e.into()),
        }
        // It does not listen yet, or not any more.
        outcome = StopOutcome::Stopped;
        if Instant::now() >= deadline {
            return Err(ClientError::TimedOut.into());
        }
        thread::sleep(RETRY_INTERVAL);
    }
}
