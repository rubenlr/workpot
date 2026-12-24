use crate::error::{ServiceError, io_error};
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

/// Exclusive right to serve one database. The operating system releases it when the process
/// ends, however it ends.
///
/// The lock file itself stays on disk: deleting it would let a second process lock a new file
/// with the same name while the first still holds the old one.
#[derive(Debug)]
pub struct ServiceLock {
    _file: File,
}

impl ServiceLock {
    /// Take the lock, or return `None` when another service holds it.
    pub fn try_acquire(path: &Path) -> Result<Option<Self>, ServiceError> {
        let file = open_lock_file(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self { _file: file })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(lock_failed(path)(e)),
        }
    }

    /// Take the lock, waiting for as long as another service holds it.
    pub fn acquire(path: &Path) -> Result<Self, ServiceError> {
        let file = open_lock_file(path)?;
        file.lock().map_err(lock_failed(path))?;
        Ok(Self { _file: file })
    }

    /// Whether a service holds the lock right now. Creates nothing.
    pub fn is_held(path: &Path) -> Result<bool, ServiceError> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(lock_failed(path)(e)),
        };
        // Shared, so that two callers do not take each other for a service.
        match file.try_lock_shared() {
            Ok(()) => Ok(false),
            Err(TryLockError::WouldBlock) => Ok(true),
            Err(TryLockError::Error(e)) => Err(lock_failed(path)(e)),
        }
    }
}

fn lock_failed(path: &Path) -> impl FnOnce(std::io::Error) -> ServiceError {
    io_error(format!("could not lock {}", path.display()))
}

fn open_lock_file(path: &Path) -> Result<File, ServiceError> {
    if let Some(directory) = path.parent() {
        make_private(directory)?;
    }
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(io_error(format!("could not open {}", path.display())))
}

/// Create Workpot's own data directory as `0700`, or tighten the one an older version made.
fn make_private(directory: &Path) -> Result<(), ServiceError> {
    create_private_dir(directory)?;
    let action = || format!("could not restrict access to {}", directory.display());
    let mode = fs::metadata(directory)
        .map_err(io_error(action()))?
        .permissions()
        .mode();
    if mode & 0o077 == 0 {
        return Ok(());
    }
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).map_err(io_error(action()))
}

/// Create `directory` and its missing parents as `0700`. Leaves existing ones alone.
pub(crate) fn create_private_dir(directory: &Path) -> Result<(), ServiceError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
        .map_err(io_error(format!(
            "could not create {}",
            directory.display()
        )))
}
