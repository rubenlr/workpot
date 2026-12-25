//! Notices what a write changes in the catalog, and tells it once it is committed.
//!
//! Triggers of the write connection compare every row before and after. They note what differs in
//! a temporary table, which a rollback empties like any other. So nobody who writes has to think
//! of it, and [`DbPool::with_write`](super::db::DbPool::with_write) tells exactly what is stored.

use crate::domain::{Change, RepoChange};
use crate::error::Result;
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ValueRef};
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Columns of `locations` that no client sees, or that every refresh changes. Those of a new
/// migration are compared unless they are listed here.
const UNTOLD_COLUMNS: &[&str] = &["excluded", "git_refreshed_at", "project_id"];

/// Tables that belong to a repo: the column with its path, and what a change of a row means.
const DETAIL_TABLES: &[(&str, &str, RepoChange)] = &[
    ("repo_tags", "repo_path", RepoChange::Record),
    ("branches", "location_path", RepoChange::Branches),
    ("repo_hidden_branches", "repo_path", RepoChange::Branches),
    ("worktrees", "location_path", RepoChange::Worktrees),
];

fn code(change: RepoChange) -> &'static str {
    match change {
        RepoChange::Added => "added",
        RepoChange::Removed => "removed",
        RepoChange::Record => "record",
        RepoChange::Branches => "branches",
        RepoChange::Worktrees => "worktrees",
    }
}

impl FromSql for RepoChange {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "added" => Ok(Self::Added),
            "removed" => Ok(Self::Removed),
            "record" => Ok(Self::Record),
            "branches" => Ok(Self::Branches),
            "worktrees" => Ok(Self::Worktrees),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

/// Start to notice changes on the write connection, whose schema must be up to date.
pub(super) fn watch(conn: &Connection) -> Result<()> {
    // In memory: a service can outlive the temporary directory that it was started with.
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    // The primary key keeps this small: a repo with a thousand new branches is one row.
    conn.execute_batch(
        "CREATE TEMP TABLE catalog_changes (
           path TEXT NOT NULL,
           change TEXT NOT NULL,
           PRIMARY KEY (path, change)
         )",
    )?;
    watch_repos(conn)?;
    for (table, path_column, change) in DETAIL_TABLES {
        watch_details(conn, table, path_column, *change)?;
    }
    Ok(())
}

/// `excluded` hides a repo, which looks like removing it.
///
/// Nothing may update the `path` of a row, which would look like a changed record, or use
/// `INSERT OR REPLACE`, which would look like a new repo.
fn watch_repos(conn: &Connection) -> Result<()> {
    let record_differs = differs(conn, "locations", UNTOLD_COLUMNS)?;
    let added = note("NEW.path", RepoChange::Added);
    let removed = note("OLD.path", RepoChange::Removed);
    let record = note("NEW.path", RepoChange::Record);
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER locations_insert AFTER INSERT ON main.locations
           WHEN NEW.excluded = 0 BEGIN {added} END;
         CREATE TEMP TRIGGER locations_delete AFTER DELETE ON main.locations
           WHEN OLD.excluded = 0 BEGIN {removed} END;
         CREATE TEMP TRIGGER locations_show AFTER UPDATE ON main.locations
           WHEN OLD.excluded = 1 AND NEW.excluded = 0 BEGIN {added} END;
         CREATE TEMP TRIGGER locations_hide AFTER UPDATE ON main.locations
           WHEN OLD.excluded = 0 AND NEW.excluded = 1 BEGIN {removed} END;
         CREATE TEMP TRIGGER locations_update AFTER UPDATE ON main.locations
           WHEN {record_differs} BEGIN {record} END;"
    ))?;
    Ok(())
}

fn watch_details(
    conn: &Connection,
    table: &str,
    path_column: &str,
    change: RepoChange,
) -> Result<()> {
    let differs = differs(conn, table, &[])?;
    let old = note(&format!("OLD.{path_column}"), change);
    let new = note(&format!("NEW.{path_column}"), change);
    conn.execute_batch(&format!(
        "CREATE TEMP TRIGGER {table}_insert AFTER INSERT ON main.{table} BEGIN {new} END;
         CREATE TEMP TRIGGER {table}_delete AFTER DELETE ON main.{table} BEGIN {old} END;
         CREATE TEMP TRIGGER {table}_update AFTER UPDATE ON main.{table}
           WHEN {differs} BEGIN {old} {new} END;"
    ))?;
    Ok(())
}

/// Condition that a column of `table` has another value than before.
fn differs(conn: &Connection, table: &str, ignored: &[&str]) -> Result<String> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let columns = statement
        .query_map(params![table], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let comparisons: Vec<String> = columns
        .iter()
        .filter(|column| !ignored.contains(&column.as_str()))
        .map(|column| format!("OLD.\"{column}\" IS NOT NEW.\"{column}\""))
        .collect();
    Ok(format!("({})", comparisons.join(" OR ")))
}

/// Not `INSERT OR IGNORE`: the conflict clause of the statement that fires a trigger wins over the
/// one inside it.
fn note(path: &str, change: RepoChange) -> String {
    let change = code(change);
    format!(
        "INSERT INTO catalog_changes (path, change) SELECT {path}, '{change}'
         WHERE NOT EXISTS (
           SELECT 1 FROM catalog_changes WHERE path = {path} AND change = '{change}'
         );"
    )
}

/// What was committed on `conn` since the last call.
pub(super) fn take(conn: &Connection) -> Vec<Change> {
    read_and_clear(conn).unwrap_or_else(|e| {
        log::error!("cannot tell what has changed in the catalog: {e}");
        vec![Change::Catalog]
    })
}

/// The changes of one repo, in the order in which they were first noted.
struct RepoChanges {
    path: String,
    is_listed: bool,
    noted: Vec<RepoChange>,
}

fn read_and_clear(conn: &Connection) -> Result<Vec<Change>> {
    let repos = read(conn)?;
    if !repos.is_empty() {
        conn.execute("DELETE FROM temp.catalog_changes", [])?;
    }
    Ok(repos.into_iter().flat_map(RepoChanges::sum_up).collect())
}

fn read(conn: &Connection) -> Result<Vec<RepoChanges>> {
    let mut statement = conn.prepare_cached(
        "SELECT path, change, EXISTS (
           SELECT 1 FROM main.locations AS repo
           WHERE repo.path = noted.path AND repo.excluded = 0
         )
         FROM temp.catalog_changes AS noted ORDER BY noted.rowid",
    )?;
    let mut rows = statement.query([])?;
    let mut repos: Vec<RepoChanges> = Vec::new();
    let mut index_by_path: HashMap<String, usize> = HashMap::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        let change = row.get(1)?;
        let is_listed = row.get(2)?;
        let index = *index_by_path.entry(path.clone()).or_insert_with(|| {
            repos.push(RepoChanges {
                path,
                is_listed,
                noted: Vec::new(),
            });
            repos.len() - 1
        });
        repos[index].noted.push(change);
    }
    Ok(repos)
}

impl RepoChanges {
    /// Only what differs between before and after counts, not the way there.
    fn sum_up(self) -> Vec<Change> {
        let comes_or_goes =
            |change: &&RepoChange| matches!(change, RepoChange::Added | RepoChange::Removed);
        let first_step = self.noted.iter().find(comes_or_goes);
        let was_listed = match first_step {
            Some(change) => *change == RepoChange::Removed,
            None => self.is_listed,
        };
        let changes = match (was_listed, self.is_listed) {
            (false, false) => Vec::new(),
            (false, true) => vec![RepoChange::Added],
            (true, false) => vec![RepoChange::Removed],
            (true, true) => {
                let is_new_row = first_step.is_some();
                let mut changes = self.noted;
                changes.retain(|change| !comes_or_goes(&change));
                if is_new_row && !changes.contains(&RepoChange::Record) {
                    changes.insert(0, RepoChange::Record);
                }
                changes
            }
        };
        let path = PathBuf::from(self.path);
        changes
            .into_iter()
            .map(|change| Change::Repo {
                path: path.clone(),
                change,
            })
            .collect()
    }
}

/// Gets every change, in the order of the commits.
///
/// Called on the thread that wrote, without any lock of the database or the configuration. Must
/// return at once and must not use the [`AppState`](crate::AppState).
pub type ChangeListener = Arc<dyn Fn(Change) + Send + Sync>;

/// Takes changes from under the lock of the database to the listener.
#[derive(Default)]
pub(super) struct ChangeFeed {
    listener: Option<ChangeListener>,
    /// Filled under the lock of the database, which keeps the order of the commits.
    outbox: Mutex<Vec<Change>>,
    /// Held while somebody delivers, so that nobody overtakes.
    delivery: Mutex<()>,
}

impl ChangeFeed {
    pub(super) fn set_listener(&mut self, listener: ChangeListener) {
        self.listener = Some(listener);
    }

    /// Returns whether there is something to [`Self::deliver`].
    pub(super) fn put(&self, changes: Vec<Change>) -> bool {
        if self.listener.is_none() || changes.is_empty() {
            return false;
        }
        lock(&self.outbox).extend(changes);
        true
    }

    /// On return, the listener has everything that this thread has put in.
    pub(super) fn deliver(&self) {
        let Some(listener) = &self.listener else {
            return;
        };
        let _in_order = lock(&self.delivery);
        let changes = std::mem::take(&mut *lock(&self.outbox));
        for change in changes {
            listener(change);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
