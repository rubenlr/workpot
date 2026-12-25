//! The repos that the user works with, and a fresh look at one of them.
//!
//! Reading and saving are apart: reading a big repo takes seconds, and nobody should wait for a
//! lock of the catalog meanwhile.

use crate::domain::GitState;
use crate::error::Result;
use crate::infra::git::{self, BranchRef, WorktreeHead};
use crate::services::{catalog, git_state, local_catalog_sync};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const SECS_PER_DAY: i64 = 24 * 60 * 60;

/// Repos of the catalog that share a git directory: a repo and its linked worktrees. At least one
/// of them is pinned or was opened lately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveProject {
    pub git_common_dir: PathBuf,
    pub locations: Vec<PathBuf>,
}

/// What to look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// Read the git state only of the locations with these git directories, and not of all. The
    /// one of a linked worktree is in the `worktrees` folder of the shared one.
    pub only: Option<BTreeSet<PathBuf>>,
    /// Also read the branches and worktrees.
    pub graph: bool,
}

impl Look {
    /// Finds everything but new branches and worktrees, such as edited files.
    pub const STATES: Self = Self {
        only: None,
        graph: false,
    };
    pub const EVERYTHING: Self = Self {
        only: None,
        graph: true,
    };

    pub fn at(git_dir: PathBuf, graph: bool) -> Self {
        Self {
            only: Some(BTreeSet::from([git_dir])),
            graph,
        }
    }

    /// Covers both.
    #[must_use]
    pub fn and(self, other: Self) -> Self {
        Self {
            only: self.only.zip(other.only).map(|(mut these, those)| {
                these.extend(those);
                these
            }),
            graph: self.graph || other.graph,
        }
    }

    fn wants_state_of(&self, location: &Path) -> bool {
        // One that cannot be read has an error to tell.
        self.only.as_ref().is_none_or(|git_dirs| {
            git::own_git_dir(location).map_or(true, |own| git_dirs.contains(&own))
        })
    }
}

/// What [`ActiveProject::look`] has found, still to be saved.
#[derive(Debug)]
pub struct ProjectSnapshot {
    locations: Vec<LocationSnapshot>,
    /// `None` when they were not read, or could not be.
    branches: Option<Vec<BranchRef>>,
}

#[derive(Debug)]
struct LocationSnapshot {
    path_key: String,
    state: Option<GitState>,
    worktrees: Option<Vec<WorktreeHead>>,
}

/// Most important first, in case that not all of them can be watched: the pinned ones, then the
/// ones that were opened last.
pub(crate) fn list(conn: &Connection, active_days: u32) -> Result<Vec<ActiveProject>> {
    let opened_after = git_state::unix_now_secs() - i64::from(active_days) * SECS_PER_DAY;
    let mut stmt = conn.prepare(
        "WITH active AS (
           SELECT git_common_dir, MAX(pinned) AS pinned, MAX(last_opened_at) AS opened
           FROM locations
           WHERE excluded = 0 AND git_common_dir <> '' AND (pinned = 1 OR last_opened_at > ?1)
           GROUP BY git_common_dir
         )
         SELECT git_common_dir, path FROM locations JOIN active USING (git_common_dir)
         WHERE excluded = 0
         ORDER BY active.pinned DESC, active.opened DESC, git_common_dir, path",
    )?;
    let mut rows = stmt.query(params![opened_after])?;
    let mut projects: Vec<ActiveProject> = Vec::new();
    while let Some(row) = rows.next()? {
        let git_common_dir = PathBuf::from(row.get::<_, String>(0)?);
        let location = PathBuf::from(row.get::<_, String>(1)?);
        match projects.last_mut() {
            Some(project) if project.git_common_dir == git_common_dir => {
                project.locations.push(location);
            }
            _ => projects.push(ActiveProject {
                git_common_dir,
                locations: vec![location],
            }),
        }
    }
    Ok(projects)
}

impl ActiveProject {
    /// Read the repo on disk. Changes nothing there, and needs no lock of the catalog.
    ///
    /// Leaves out a location whose folder is gone. Only a sync can tell whether it was deleted, or
    /// is on a volume that is not mounted.
    pub fn look(&self, look: &Look) -> ProjectSnapshot {
        let present: Vec<&PathBuf> = self.locations.iter().filter(|path| path.exists()).collect();
        let graph_of = present.first().filter(|_| look.graph);
        let linked = graph_of.and_then(|path| or_log(path, git::linked_worktree_heads(path)));
        let branches = graph_of.and_then(|path| or_log(path, git::list_branch_refs(path)));
        let locations = present
            .into_iter()
            .map(|path| LocationSnapshot {
                path_key: path.display().to_string(),
                state: look
                    .wants_state_of(path)
                    .then(|| git_state::state_or_error(path)),
                worktrees: linked
                    .clone()
                    .and_then(|linked| or_log(path, git::worktree_rows(path, linked))),
            })
            .collect();
        ProjectSnapshot {
            locations,
            branches,
        }
    }
}

fn or_log<T>(path: &Path, result: Result<T>) -> Option<T> {
    result
        .inspect_err(|e| log::warn!("cannot look at {}: {e}", path.display()))
        .ok()
}

pub(crate) fn save(conn: &Connection, snapshot: ProjectSnapshot) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for location in snapshot.locations {
        let key = &location.path_key;
        if !catalog::is_listed(&tx, key)? {
            log::debug!("{key} left the catalog meanwhile");
            continue;
        }
        if let Some(state) = &location.state {
            git_state::persist_readable_state(&tx, key, state)?;
        }
        local_catalog_sync::save_location_git_graph(
            &tx,
            key,
            location.worktrees,
            snapshot.branches.as_deref(),
        )?;
    }
    tx.commit()?;
    Ok(())
}
