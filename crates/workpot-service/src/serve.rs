use crate::client::{Client, ClientError};
use crate::error::{ServiceError, io_error};
use crate::lock::ServiceLock;
use crate::server::{Server, unix_now};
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

    // The directory that the service was started from is none of its business: it must not keep
    // it in use, and relative names in requests must not find something there.
    std::env::set_current_dir("/").map_err(io_error("could not leave the working directory"))?;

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
///
/// A service that is waiting to take over keeps running, unless the first one was already
/// stopping: then the one that takes over is stopped as well.
pub fn stop() -> Result<StopOutcome, ServiceError> {
    stop_service(
        &paths::service_socket_file()?,
        &paths::service_lock_file()?,
        TRANSITION_TIMEOUT,
    )
}

fn stop_service(
    socket_path: &Path,
    lock_path: &Path,
    timeout: Duration,
) -> Result<StopOutcome, ServiceError> {
    let begun_at = unix_now();
    let deadline = Instant::now() + timeout;
    let mut outcome = StopOutcome::WasNotRunning;
    let mut was_cut_off = false;
    loop {
        match Client::connect(socket_path) {
            // Somebody else stopped the first one, and a waiting one took over.
            Ok(_) if was_cut_off && started_since(socket_path, begun_at) => {
                return Ok(StopOutcome::Stopped);
            }
            Ok(client) => match client.shut_down() {
                // Somebody else is stopping it, or it had no resources to serve us.
                Err(ClientError::Disconnected) => was_cut_off = true,
                stopped => return Ok(stopped.map(|()| StopOutcome::Stopped)?),
            },
            Err(ClientError::Disconnected) => was_cut_off = true,
            Err(ClientError::NotRunning(_)) if ServiceLock::is_held(lock_path)? => {}
            Err(ClientError::NotRunning(_)) => return Ok(outcome),
            Err(e) => return Err(e.into()),
        }
        // It does not listen yet, or not any more.
        outcome = StopOutcome::Stopped;
        if Instant::now() >= deadline {
            return Err(ServiceError::NoAnswer {
                socket: socket_path.to_path_buf(),
                lock: lock_path.to_path_buf(),
            });
        }
        thread::sleep(RETRY_INTERVAL);
    }
}

fn started_since(socket_path: &Path, unix_seconds: i64) -> bool {
    Client::connect(socket_path)
        .and_then(|mut client| client.hello())
        .is_ok_and(|hello| hello.started_at >= unix_seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    const SHORT: Duration = Duration::from_millis(200);

    struct Files {
        _directory: tempfile::TempDir,
        socket: PathBuf,
        lock: PathBuf,
    }

    fn files() -> Files {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        Files {
            socket: directory.path().join("s.sock"),
            lock: directory.path().join("s.lock"),
            _directory: directory,
        }
    }

    fn answer(stream: &UnixStream, response: &str) -> String {
        let mut request = String::new();
        BufReader::new(stream)
            .read_line(&mut request)
            .expect("read");
        let mut stream = stream;
        writeln!(stream, "{response}").expect("write");
        request
    }

    #[test]
    fn lock_holder_that_does_not_listen_is_an_error_that_names_the_files() {
        let files = files();
        let _lock = ServiceLock::try_acquire(&files.lock).expect("lock");

        let error = stop_service(&files.socket, &files.lock, SHORT)
            .expect_err("nothing was stopped")
            .to_string();

        assert!(
            error.contains("s.lock") && error.contains("s.sock"),
            "{error}"
        );
        assert!(error.contains("WORKPOT_SOCKET"), "{error}");
    }

    #[test]
    fn service_that_drops_every_client_is_not_reported_as_stopped() {
        let files = files();
        let listener = UnixListener::bind(&files.socket).expect("bind");
        // Ends with the test process.
        thread::spawn(move || listener.incoming().for_each(drop));

        let stopped = stop_service(&files.socket, &files.lock, SHORT);

        assert!(
            matches!(stopped, Err(ServiceError::NoAnswer { .. })),
            "{stopped:?}"
        );
    }

    #[test]
    fn service_that_dropped_one_client_is_asked_again() {
        let files = files();
        let listener = UnixListener::bind(&files.socket).expect("bind");
        let service = thread::spawn(move || {
            let accept = || listener.accept().expect("accept").0;
            drop(accept());
            let retry = accept();
            answer(
                &accept(),
                r#"{"id":1,"result":{"service_version":"1","protocol":1,"pid":1,"started_at":0}}"#,
            );
            answer(&retry, r#"{"id":1,"result":{}}"#)
        });

        let stopped = stop_service(&files.socket, &files.lock, TRANSITION_TIMEOUT);

        assert_eq!(stopped.expect("stopped"), StopOutcome::Stopped);
        let request = service.join().expect("service");
        assert!(request.contains("service.shutdown"), "{request}");
    }
}
