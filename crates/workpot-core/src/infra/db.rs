use crate::domain::Change;
use crate::error::{Result, WorkpotError};
use crate::infra::changes::{self, ChangeFeed, ChangeListener};
use crate::infra::migrations;
use crate::infra::store::{DatabaseReset, reset_database};
use rusqlite::{Connection, OpenFlags};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

fn lock_poison<T>(_: PoisonError<T>) -> WorkpotError {
    WorkpotError::Config("database connection lock poisoned".to_string())
}

/// `None` only after a [`DbPool::reset`] that could not open the new database.
type Slot = Mutex<Option<Connection>>;

/// Read + write SQLite connections to the same database file (WAL allows concurrent readers).
pub struct DbPool {
    read: Slot,
    write: Slot,
    folders: Mutex<()>,
    changes: ChangeFeed,
}

impl DbPool {
    pub fn open(path: &Path) -> Result<Self> {
        let (read, write) = open_connections(path)?;
        Ok(Self {
            read: Mutex::new(Some(read)),
            write: Mutex::new(Some(write)),
            folders: Mutex::new(()),
            changes: ChangeFeed::default(),
        })
    }

    /// From now on, tell `listener` what [`Self::with_write`] and [`Self::reset`] change.
    pub(crate) fn set_change_listener(&mut self, listener: ChangeListener) {
        self.changes.set_listener(listener);
    }

    /// Tell the listener something that is not in the database. Not under any lock.
    pub(crate) fn tell(&self, changes: Vec<Change>) {
        if self.changes.put(changes) {
            self.changes.deliver();
        }
    }

    /// Delete the database at `path`, which must be the one that this pool has open, and open a
    /// fresh one.
    pub(crate) fn reset(&mut self, path: &Path) -> Result<DatabaseReset> {
        let reset = self.replace_database(path);
        // Also after a failure, which may have deleted a part of the files.
        self.tell(vec![Change::Catalog]);
        reset
    }

    fn replace_database(&mut self, path: &Path) -> Result<DatabaseReset> {
        // Before deleting: the last connection to close deletes the WAL file by name, which would
        // be the one of the new database.
        for slot in [&mut self.read, &mut self.write] {
            *slot.get_mut().unwrap_or_else(PoisonError::into_inner) = None;
        }
        let reset = reset_database(path);
        // Also when a file could not be deleted: the old catalog is better than none.
        let (read, write) = open_connections(path)?;
        self.read = Mutex::new(Some(read));
        self.write = Mutex::new(Some(write));
        reset
    }

    /// Held while repo folders move, and while somebody compares folders with the catalog: a repo
    /// on the move would look deleted, and lose its row with its tags and notes.
    ///
    /// Take it before a connection.
    pub(crate) fn lock_folders(&self) -> MutexGuard<'_, ()> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn with_read<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        with_connection(&self.read, f)
    }

    /// Tells the listener of the changes what `f` has committed, after letting go of the
    /// connection.
    pub fn with_write<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&Connection) -> Result<T>,
    {
        let mut has_changed = false;
        let result = with_connection(&self.write, |conn| {
            let result = f(conn);
            // Also after an error: a part of the work may be committed.
            has_changed = self.changes.put(changes::take(conn));
            result
        });
        if has_changed {
            self.changes.deliver();
        }
        result
    }
}

/// The one for reading and the one for writing.
fn open_connections(path: &Path) -> Result<(Connection, Connection)> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    let mut write = Connection::open(path)?;
    configure_connection(&mut write)?;
    migrations::apply_migrations(&mut write)?;
    changes::watch(&write)?;

    Ok((open_read_only(path)?, write))
}

/// A connection of its own for the database of an open [`DbPool`]. The one of the pool can be
/// taken for long: a sync looks at the folders of all repos while it has it.
pub(crate) fn open_read_only(path: &Path) -> Result<Connection> {
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    configure_connection(&mut connection)?;
    Ok(connection)
}

fn with_connection<T>(slot: &Slot, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    let guard = slot.lock().map_err(lock_poison)?;
    let connection = guard.as_ref().ok_or_else(|| {
        std::io::Error::other("the catalog is closed because resetting it failed; reset it again")
    })?;
    f(connection)
}

fn configure_connection(conn: &mut Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}
