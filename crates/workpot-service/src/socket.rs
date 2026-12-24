use crate::error::{ServiceError, SocketPathTooLong, io_error};
use crate::lock::create_private_dir;
use rustix::fs::Mode;
use rustix::process::umask;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// `sun_path` holds 108 bytes on Linux and 104 on macOS and the BSDs, including the final NUL.
const MAX_PATH_BYTES: usize = if cfg!(target_os = "linux") { 107 } else { 103 };

pub(crate) fn check_path(path: &Path) -> Result<(), SocketPathTooLong> {
    let length = path.as_os_str().as_bytes().len();
    if length > MAX_PATH_BYTES {
        return Err(SocketPathTooLong {
            path: path.to_path_buf(),
            length,
            max: MAX_PATH_BYTES,
        });
    }
    Ok(())
}

/// A service accepts at once, so this only guards against one that is suspended.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Connect to `path`, waiting at most `timeout` while the queue of the listener is full.
#[cfg(target_os = "linux")]
pub(crate) fn connect(path: &Path, timeout: Duration) -> io::Result<UnixStream> {
    use rustix::io::Errno;
    use rustix::net::sockopt::{Timeout, set_socket_timeout};
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, socket_with};

    let address = SocketAddrUnix::new(path)?;
    let socket = socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    // Linux applies this limit to connecting as well.
    set_socket_timeout(&socket, Timeout::Send, Some(whole_millis(timeout)))?;
    loop {
        match rustix::net::connect(&socket, &address) {
            Ok(()) => return Ok(UnixStream::from(socket)),
            Err(Errno::INTR) => {}
            Err(Errno::AGAIN) => return Err(ErrorKind::TimedOut.into()),
            Err(e) => return Err(e.into()),
        }
    }
}

/// A limit that the kernel accepts: zero would mean no limit, and `rustix` rounds the last
/// nanoseconds of a second up to a million microseconds, which is an error.
#[cfg(target_os = "linux")]
fn whole_millis(timeout: Duration) -> Duration {
    Duration::new(timeout.as_secs(), timeout.subsec_millis() * 1_000_000)
        .max(Duration::from_millis(1))
}

/// Connect to `path`. Never waits: a full queue refuses the connection on macOS and the BSDs.
#[cfg(not(target_os = "linux"))]
pub(crate) fn connect(path: &Path, _timeout: Duration) -> io::Result<UnixStream> {
    UnixStream::connect(path)
}

/// The listening socket of the service. Removes its file when dropped.
pub(crate) struct ServiceSocket {
    listener: UnixListener,
    path: PathBuf,
    file: FileId,
}

impl ServiceSocket {
    /// Listen on `path` with access for the user only, replacing a socket that a crashed
    /// service left behind.
    ///
    /// The caller must hold the service lock, which makes a leftover socket of the same database
    /// stale for certain. Two databases that are pointed at one `WORKPOT_SOCKET` by mistake have
    /// two locks; keeping a socket that answers reports that mistake, except when both services
    /// start at the same moment.
    pub(crate) fn bind(path: &Path) -> Result<Self, ServiceError> {
        check_path(path)?;
        if let Some(directory) = path.parent() {
            create_private_dir(directory)?;
        }
        remove_stale(path)?;
        let listener = bind_private(path)
            .map_err(io_error(format!("could not listen on {}", path.display())))?;
        let file = FileId::of(path)
            .map_err(io_error(format!("could not read back {}", path.display())))?;
        Ok(Self {
            listener,
            path: path.to_path_buf(),
            file,
        })
    }

    pub(crate) fn listener(&self) -> &UnixListener {
        &self.listener
    }
}

impl Drop for ServiceSocket {
    fn drop(&mut self) {
        // Someone may have deleted the file and another service may have made a new one.
        let still_ours = FileId::of(&self.path).is_ok_and(|file| file == self.file);
        if !still_ours {
            log::warn!(
                "{} is no longer our socket; left alone",
                self.path.display()
            );
            return;
        }
        if let Err(e) = fs::remove_file(&self.path) {
            log::warn!("could not remove {}: {e}", self.path.display());
        }
    }
}

#[derive(PartialEq, Eq)]
struct FileId {
    device: u64,
    inode: u64,
}

impl FileId {
    fn of(path: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(path)?;
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        })
    }
}

fn remove_stale(path: &Path) -> Result<(), ServiceError> {
    let failed = |e| io_error(format!("could not replace {}", path.display()))(e);
    match fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.file_type().is_socket() => {
            return Err(ServiceError::NotASocket(path.to_path_buf()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(failed(e)),
    }
    match connect(path, CONNECT_TIMEOUT) {
        Ok(_) => Err(ServiceError::SocketInUse(path.to_path_buf())),
        Err(e) if e.kind() == ErrorKind::TimedOut => {
            Err(ServiceError::SocketInUse(path.to_path_buf()))
        }
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => {
            log::info!("removing the stale socket {}", path.display());
            fs::remove_file(path).map_err(failed)
        }
        Err(e) => Err(failed(e)),
    }
}

/// The umask is process-wide, so only one thread may change it at a time.
static UMASK: Mutex<()> = Mutex::new(());

fn bind_private(path: &Path) -> io::Result<UnixListener> {
    let listener = bind_with_private_umask(path)?;
    // Only the user's own execute bit is left to remove.
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

/// Bind so that nobody else can connect at any moment.
///
/// `bind` creates the file with the process umask, so a `chmod` alone would leave a window in
/// which others can connect. `0077` instead of `0177` keeps directories usable that another
/// thread happens to create meanwhile.
fn bind_with_private_umask(path: &Path) -> io::Result<UnixListener> {
    let _guard = UMASK.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = umask(Mode::RWXG | Mode::RWXO);
    let bound = UnixListener::bind(path);
    umask(previous);
    bound
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn short_tempdir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("wp")
            .tempdir_in("/tmp")
            .expect("tempdir")
    }

    fn current_umask() -> Mode {
        let _guard = UMASK.lock().unwrap_or_else(PoisonError::into_inner);
        let current = umask(Mode::RWXG | Mode::RWXO);
        umask(current);
        current
    }

    #[test]
    fn socket_is_private_from_the_moment_it_exists() {
        let directory = short_tempdir();
        let path = directory.path().join("s.sock");
        let before = current_umask();

        let _listener = bind_with_private_umask(&path).expect("bind");

        let mode = fs::metadata(&path).expect("metadata").permissions().mode();
        assert_eq!(mode & 0o077, 0, "{mode:o}");
        assert_eq!(current_umask(), before, "umask is restored");
    }

    #[test]
    fn full_queue_of_a_suspended_service_does_not_hold_up_a_client() {
        const LIMIT: Duration = Duration::from_millis(50);
        let directory = short_tempdir();
        let path = directory.path().join("s.sock");
        let never_accepts = UnixListener::bind(&path).expect("bind");
        // The usual queue there is longer than the number of files a process may open.
        #[cfg(target_os = "linux")]
        rustix::net::listen(&never_accepts, 1).expect("listen");
        let begun = Instant::now();

        let mut waiting = Vec::new();
        let refused = loop {
            match connect(&path, LIMIT) {
                Ok(stream) => waiting.push(stream),
                Err(e) => break e.kind(),
            }
        };

        let expected = if cfg!(target_os = "linux") {
            ErrorKind::TimedOut
        } else {
            ErrorKind::ConnectionRefused
        };
        assert_eq!(refused, expected, "after {} clients", waiting.len());
        assert!(begun.elapsed() < Duration::from_secs(20));
        drop(never_accepts);
    }

    #[test]
    fn any_time_that_is_left_is_a_valid_limit() {
        let directory = short_tempdir();
        let path = directory.path().join("s.sock");
        let _listener = UnixListener::bind(&path).expect("bind");
        for left in [Duration::ZERO, Duration::from_nanos(4_999_999_999)] {
            connect(&path, left).expect("connect");
        }
    }

    #[test]
    fn path_limit_matches_the_operating_system() {
        let directory = short_tempdir();
        let base = directory.path().as_os_str().len() + 1;
        let longest = directory.path().join("s".repeat(MAX_PATH_BYTES - base));
        let too_long = directory.path().join("s".repeat(MAX_PATH_BYTES - base + 1));

        ServiceSocket::bind(&longest).expect("longest path");

        assert!(UnixListener::bind(&too_long).is_err());
        let error = check_path(&too_long).expect_err("too long").to_string();
        assert!(error.contains("WORKPOT_SOCKET"), "{error}");
        assert!(error.contains(&(MAX_PATH_BYTES + 1).to_string()), "{error}");
    }
}
