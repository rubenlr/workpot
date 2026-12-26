use crate::client::{Client, ClientError};
use crate::error::{ServiceError, io_error};
use crate::lock::ServiceLock;
use crate::protocol::error_code;
use crate::server::{Server, unix_now};
use crate::shutdown::Shutdown;
use crate::socket::check_path;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use workpot_core::AppState;
use workpot_core::infra::desktop::DesktopNotifier;
use workpot_core::infra::paths;
use workpot_core::infra::store::{self, DatabaseReset};

/// How long to wait for a service that holds the lock without answering: it is starting or
/// stopping. Longer than a stopping service takes to give up on running requests.
const TRANSITION_TIMEOUT: Duration = Duration::from_secs(10);

const RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// A service that listens answers at once, unless it is suspended.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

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

    allow_many_folders();

    // Listen last, so that an answer means that the catalog is open.
    let state = AppState::open()?;
    let server = Server::bind(&socket_path, state, lock, shutdown)?
        .with_notifier(Arc::new(DesktopNotifier::of_this_system()));
    log::info!(
        "workpot service {} listens on {}",
        crate::version(),
        socket_path.display()
    );
    server.run()
}

/// macOS gives a process that a supervisor starts 256 file descriptors, and how many folders the
/// watcher takes depends on that number: about 20 then, which is enough for 7 to 10 projects.
#[cfg(target_os = "macos")]
fn allow_many_folders() {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

    /// The most that every macOS accepts.
    const FILES: u64 = 10_240;
    let limit = getrlimit(Resource::Nofile);
    let wanted = limit.maximum.map_or(FILES, |maximum| maximum.min(FILES));
    if limit.current.is_none_or(|current| current >= wanted) {
        return;
    }
    let raised = Rlimit {
        current: Some(wanted),
        ..limit
    };
    if let Err(e) = setrlimit(Resource::Nofile, raised) {
        log::warn!("cannot raise the limit of open files to {wanted}: {e}");
    }
}

/// A watched folder takes no file descriptor elsewhere.
#[cfg(not(target_os = "macos"))]
fn allow_many_folders() {}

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
    // An error from the service, such as another protocol, is an answer too.
    matches!(
        Client::greet(socket_path, HELLO_TIMEOUT),
        Ok(_) | Err(ClientError::Service(_))
    )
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
                // Its places for clients like this one become free again soon.
                Err(ClientError::Service(e))
                    if e.code == error_code::TOO_MANY_CONNECTIONS && Instant::now() < deadline => {}
                stopped => return Ok(stopped.map(|()| StopOutcome::Stopped)?),
            },
            Err(ClientError::Disconnected) => was_cut_off = true,
            Err(ClientError::NotRunning(_)) if ServiceLock::is_held(lock_path)? => {}
            Err(ClientError::NotRunning(_)) => return Ok(outcome),
            Err(e) => return Err(e.into()),
        }
        if outcome == StopOutcome::WasNotRunning {
            log::debug!("waiting for a service that is starting, stopping or full");
        }
        // It does not listen yet, or not any more, or has no free place.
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
    Client::greet(socket_path, HELLO_TIMEOUT)
        .is_ok_and(|(_, hello)| hello.started_at >= unix_seconds)
}

/// Delete the catalog of the user: through the service when one answers, else directly.
///
/// Works when the catalog keeps a service from starting, and starts none.
pub fn reset_database() -> Result<DatabaseReset, ServiceError> {
    reset(
        &paths::service_socket_file()?,
        &paths::service_lock_file()?,
        &paths::database_file()?,
        TRANSITION_TIMEOUT,
    )
}

fn reset(
    socket_path: &Path,
    lock_path: &Path,
    database: &Path,
    timeout: Duration,
) -> Result<DatabaseReset, ServiceError> {
    let deadline = Instant::now() + timeout;
    loop {
        let reset = Client::greet(socket_path, HELLO_TIMEOUT)
            .and_then(|(mut client, _)| client.reset_database());
        match reset {
            Err(e) if means_no_service(&e) => {}
            reset => return Ok(reset?),
        }
        // Nobody may have the files open while they go. Not only services take the lock: one that
        // starts looks at it for a moment and `serve --stop` does too, so once is not enough.
        if let Some(_lock) = ServiceLock::try_acquire(lock_path)? {
            return Ok(store::reset_database(database)?);
        }
        if Instant::now() >= deadline {
            return Err(ServiceError::NoAnswer {
                socket: socket_path.to_path_buf(),
                lock: lock_path.to_path_buf(),
            });
        }
        thread::sleep(RETRY_INTERVAL);
    }
}

/// Whether there is no service to reset the catalog, or not any more. The lock tells for sure.
fn means_no_service(error: &ClientError) -> bool {
    match error {
        ClientError::NotRunning(_) | ClientError::Disconnected => true,
        // No service can listen there. One that listens elsewhere holds the lock.
        ClientError::SocketPathTooLong(_) => true,
        ClientError::Service(error) => error.code == error_code::STOPPING,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Limits;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    const SHORT: Duration = Duration::from_millis(200);

    struct Files {
        _directory: tempfile::TempDir,
        socket: PathBuf,
        lock: PathBuf,
        database: PathBuf,
    }

    impl Files {
        fn reset(&self, timeout: Duration) -> Result<DatabaseReset, ServiceError> {
            fs::write(&self.database, "catalog").expect("database");
            reset(&self.socket, &self.lock, &self.database, timeout)
        }
    }

    fn files() -> Files {
        let directory = tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir");
        Files {
            socket: directory.path().join("s.sock"),
            lock: directory.path().join("s.lock"),
            database: directory.path().join("s.db"),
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
    fn reset_waits_out_a_short_probe_of_the_lock() {
        let files = files();
        let probe = ServiceLock::try_acquire(&files.lock).expect("lock");
        let release = thread::spawn(move || {
            thread::sleep(SHORT);
            drop(probe);
        });

        let reset = files.reset(TRANSITION_TIMEOUT).expect("reset");

        assert_eq!(reset.deleted, std::slice::from_ref(&files.database));
        assert!(!files.database.exists());
        release.join().expect("release");
    }

    #[test]
    fn reset_keeps_the_files_while_a_silent_service_holds_the_lock() {
        let files = files();
        let _lock = ServiceLock::try_acquire(&files.lock).expect("lock");

        let refused = files.reset(SHORT);

        assert!(
            matches!(refused, Err(ServiceError::NoAnswer { .. })),
            "{refused:?}"
        );
        assert!(files.database.exists());
    }

    #[test]
    fn reset_keeps_the_files_of_a_service_that_refuses_it() {
        for (code, message) in [
            ("unsupported_protocol", "speaks protocol 2"),
            ("internal", "disk full"),
        ] {
            let files = files();
            let listener = UnixListener::bind(&files.socket).expect("bind");
            let service = thread::spawn(move || {
                let client = listener.accept().expect("accept").0;
                answer(
                    &client,
                    &format!(r#"{{"id":1,"error":{{"code":"{code}","message":"{message}"}}}}"#),
                )
            });

            let refused = files.reset(SHORT).expect_err("refused");

            assert_eq!(refused.to_string(), message);
            assert!(files.database.exists());
            service.join().expect("service");
        }
    }

    #[test]
    fn reset_does_not_need_a_usable_socket_path() {
        let mut files = files();
        files.socket = files.socket.with_file_name("s".repeat(200));

        files.reset(SHORT).expect("reset");

        assert!(!files.database.exists());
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

    /// More clients than there are places, and all of them only stay connected.
    #[test]
    fn stop_waits_for_a_place_when_even_the_spare_ones_are_taken() {
        let files = files();
        let config = files.lock.with_file_name("config.toml");
        fs::write(&config, "").expect("config");
        let state = AppState::open_with_paths(config, files.database.clone()).expect("state");
        let lock = ServiceLock::try_acquire(&files.lock).expect("lock");
        let shutdown = Arc::new(Shutdown::new().expect("shutdown"));
        let server = Server::bind(&files.socket, state, lock.expect("free"), shutdown)
            .expect("bind")
            .with_limits(Limits {
                max_connections: 1,
                ..Limits::default()
            });
        let service = thread::spawn(move || server.run());
        let idle: Vec<UnixStream> = (0..20)
            .map(|_| UnixStream::connect(&files.socket).expect("connect"))
            .collect();

        let stopped = stop_service(&files.socket, &files.lock, TRANSITION_TIMEOUT);

        assert_eq!(stopped.expect("stopped"), StopOutcome::Stopped);
        service.join().expect("service").expect("clean stop");
        drop(idle);
    }
}
