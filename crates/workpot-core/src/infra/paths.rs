use crate::error::{Result, WorkpotError};
use directories::BaseDirs;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Environment variable that replaces the default service socket path.
pub const SOCKET_ENV: &str = "WORKPOT_SOCKET";

pub fn config_file() -> Result<PathBuf> {
    let base = BaseDirs::new().ok_or(WorkpotError::PathsUnavailable)?;
    #[cfg(target_os = "macos")]
    let config_root = base.home_dir().join(".config");
    #[cfg(not(target_os = "macos"))]
    let config_root = base.config_dir().to_path_buf();
    Ok(config_root.join("workpot").join("config.toml"))
}

pub fn database_file() -> Result<PathBuf> {
    BaseDirs::new()
        .map(|b| b.data_dir().join("workpot").join("workpot.db"))
        .ok_or(WorkpotError::PathsUnavailable)
}

/// Socket of the service: `$WORKPOT_SOCKET`, else `workpot.sock` beside the database.
pub fn service_socket_file() -> Result<PathBuf> {
    socket_file_for(std::env::var_os(SOCKET_ENV), &database_file()?)
}

/// Lock file that allows one service per database. It stays beside the database even when
/// the socket is overridden.
pub fn service_lock_file() -> Result<PathBuf> {
    Ok(database_file()?.with_file_name("workpot.lock"))
}

/// Output of a service that the CLI started. A supervised service logs where its supervisor says.
pub fn service_log_file() -> Result<PathBuf> {
    Ok(database_file()?.with_file_name("service.log"))
}

fn socket_file_for(override_path: Option<OsString>, database: &Path) -> Result<PathBuf> {
    match override_path.filter(|path| !path.is_empty()) {
        Some(path) => Ok(std::path::absolute(path)?),
        None => Ok(database.with_file_name("workpot.sock")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATABASE: &str = "/data/workpot/workpot.db";

    fn socket_for(override_path: Option<&str>) -> PathBuf {
        socket_file_for(override_path.map(OsString::from), Path::new(DATABASE)).expect("socket")
    }

    #[test]
    fn socket_defaults_to_the_database_directory() {
        assert_eq!(socket_for(None), Path::new("/data/workpot/workpot.sock"));
        assert_eq!(
            socket_for(Some("")),
            Path::new("/data/workpot/workpot.sock")
        );
    }

    #[test]
    fn socket_override_wins_and_is_made_absolute() {
        assert_eq!(socket_for(Some("/tmp/w.sock")), Path::new("/tmp/w.sock"));

        let relative = socket_for(Some("w.sock"));
        assert!(relative.is_absolute() && relative.ends_with("w.sock"));
    }

    #[test]
    fn lock_file_is_beside_the_database() {
        let lock = service_lock_file().expect("lock");
        let database = database_file().expect("database");
        assert_eq!(lock.parent(), database.parent());
        assert!(lock.ends_with("workpot.lock"));
    }
}
