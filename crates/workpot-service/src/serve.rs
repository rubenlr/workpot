use crate::error::ServiceError;
use crate::lock::ServiceLock;
use crate::server::Server;
use crate::shutdown::Shutdown;
use crate::socket::check_path;
use std::path::Path;
use std::sync::Arc;
use workpot_core::AppState;
use workpot_core::infra::paths;

/// What to do when another service already serves the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhenLocked {
    /// Wait and take over. A supervisor would otherwise restart the service in a loop.
    Wait,
    /// Return at once; the other service is as good.
    Return,
}

/// Run the service for the user's catalog until it is asked to stop.
pub fn serve(when_locked: WhenLocked) -> Result<(), ServiceError> {
    let socket_path = paths::service_socket_file()?;
    // Before waiting, or the mistake would only show when the other service ends.
    check_path(&socket_path)?;

    let Some(lock) = acquire_lock(&paths::service_lock_file()?, when_locked)? else {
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

fn acquire_lock(path: &Path, when_locked: WhenLocked) -> Result<Option<ServiceLock>, ServiceError> {
    if let Some(lock) = ServiceLock::try_acquire(path)? {
        return Ok(Some(lock));
    }
    match when_locked {
        WhenLocked::Return => {
            log::info!("another workpot service is running");
            Ok(None)
        }
        WhenLocked::Wait => {
            log::info!("another workpot service is running; waiting to take over");
            ServiceLock::acquire(path).map(Some)
        }
    }
}
