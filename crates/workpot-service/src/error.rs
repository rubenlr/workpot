use crate::client::ClientError;
use std::path::PathBuf;
use thiserror::Error;
use workpot_core::WorkpotError;

/// Why the service could not start or keep running.
#[derive(Debug, Error)]
pub enum ServiceError {
    #[error(transparent)]
    Core(#[from] WorkpotError),

    #[error(transparent)]
    Client(#[from] ClientError),

    #[error("{action}: {source}")]
    Io {
        action: String,
        #[source]
        source: std::io::Error,
    },

    #[error(transparent)]
    SocketPathTooLong(#[from] SocketPathTooLong),

    /// The files that root creates there would keep the user out.
    #[error("{0} belongs to another user; run workpot as that user, without sudo")]
    RootForAnotherUser(PathBuf),

    #[error("{0} is in use by another process; set WORKPOT_SOCKET to another path")]
    SocketInUse(PathBuf),

    #[error(
        "a service holds {} but does not answer on {}; check that WORKPOT_SOCKET is the same for both",
        lock.display(),
        socket.display()
    )]
    NoAnswer { socket: PathBuf, lock: PathBuf },

    #[error("{0} exists and is not a socket; remove it or set WORKPOT_SOCKET to another path")]
    NotASocket(PathBuf),
}

/// The operating system stores socket paths in a small fixed buffer.
#[derive(Debug, Error, PartialEq, Eq)]
#[error(
    "socket path is too long: {} is {length} bytes and the limit is {max}; set WORKPOT_SOCKET to a shorter path",
    path.display()
)]
pub struct SocketPathTooLong {
    pub path: PathBuf,
    pub length: usize,
    pub max: usize,
}

/// Name the failed step, because a bare "Permission denied" does not say what to fix.
pub(crate) fn io_error(action: impl Into<String>) -> impl FnOnce(std::io::Error) -> ServiceError {
    move |source| ServiceError::Io {
        action: action.into(),
        source,
    }
}
