use std::io;
use std::os::unix::net::UnixStream;

/// Whether the process that listens on the other end runs as this user (or as root).
///
/// `WORKPOT_SOCKET` may point into a directory where others can create files, and a client acts
/// on what the service answers.
pub(crate) fn is_trusted(stream: &UnixStream) -> io::Result<bool> {
    Ok(is_trusted_uid(
        peer_uid(stream)?,
        rustix::process::geteuid().as_raw(),
    ))
}

fn is_trusted_uid(peer: u32, own: u32) -> bool {
    peer == own || peer == 0
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let credentials = rustix::net::sockopt::socket_peercred(stream)?;
    Ok(credentials.uid.as_raw())
}

#[cfg(not(target_os = "linux"))]
fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    use std::os::fd::AsRawFd;

    let (mut uid, mut gid) = (0, 0);
    // SAFETY: the descriptor is open while `stream` is borrowed, and both pointers are valid
    // for writes during the call.
    let result = unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) };
    if result == 0 {
        Ok(uid)
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_is_trusted() {
        let (stream, _other) = UnixStream::pair().expect("pair");
        let own = rustix::process::geteuid().as_raw();
        assert_eq!(peer_uid(&stream).expect("uid"), own);
        assert!(is_trusted(&stream).expect("trusted"));
    }

    #[test]
    fn other_users_except_root_are_not_trusted() {
        assert!(is_trusted_uid(501, 501));
        assert!(is_trusted_uid(0, 501));
        assert!(!is_trusted_uid(502, 501));
        assert!(!is_trusted_uid(501, 0));
    }
}
