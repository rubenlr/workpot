//! Merges as git will do them, with the config, the attributes and the merge drivers of the user,
//! and without a change to the repository: what they write goes to an object folder of its own.

use super::checks::{at_top, paths};
use crate::repo::{Repo, failure, stdout_of};
use crate::sandbox::quoted;
use crate::{Oid, Result};
use std::path::PathBuf;
use std::process::Command;

/// The exit status of `git merge-tree` when the merge has conflicts.
const CONFLICT: i32 = 1;

pub(super) enum Merged {
    Tree(Oid),
    /// The paths that have conflicts.
    Conflict(Vec<String>),
}

pub(super) struct Simulation {
    objects: tempfile::TempDir,
}

impl Simulation {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            objects: tempfile::tempdir()?,
        })
    }

    fn git(&self, repo: &Repo) -> Command {
        let mut command = at_top(repo, repo.git());
        command
            .env("GIT_OBJECT_DIRECTORY", self.objects.path())
            .env(
                "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                quoted(&repo.history().commondir().join("objects")),
            );
        command
    }

    pub(super) fn merge(&self, repo: &Repo, ours: Oid, theirs: Oid) -> Result<Merged> {
        let output = self
            .git(repo)
            .args(["merge-tree", "--write-tree"])
            .args([ours.to_string(), theirs.to_string()])
            .output()?;
        let printed = String::from_utf8_lossy(&output.stdout);
        if output.status.code() == Some(CONFLICT) {
            return Ok(Merged::Conflict(conflicted(&printed)));
        }
        if !output.status.success() {
            return Err(failure(&output));
        }
        let tree = printed.lines().next().unwrap_or_default();
        Ok(Merged::Tree(Oid::from_str(tree)?))
    }

    /// A commit with this tree, to merge the next one into. It is in no repository.
    pub(super) fn commit(&self, repo: &Repo, tree: Oid, parents: [Oid; 2]) -> Result<Oid> {
        let mut command = self.git(repo);
        command.args(["commit-tree", &tree.to_string(), "-m", "simulated"]);
        for parent in parents {
            command.args(["-p", &parent.to_string()]);
        }
        let printed = stdout_of(&mut command)?;
        Ok(Oid::from_str(String::from_utf8_lossy(&printed).trim())?)
    }

    /// The files that `new`, a commit or a tree, has and `old` does not.
    pub(super) fn added(&self, repo: &Repo, old: Oid, new: Oid) -> Result<Vec<PathBuf>> {
        let mut command = self.git(repo);
        command
            .args(["diff-tree", "-r", "-z", "--no-renames", "--name-only"])
            .arg("--diff-filter=A")
            .args([old.to_string(), new.to_string()]);
        Ok(paths(&stdout_of(&mut command)?))
    }
}

/// The paths of the lines `<mode> <object> <stage>\t<path>`.
fn conflicted(printed: &str) -> Vec<String> {
    let mut found: Vec<String> = printed
        .lines()
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.split_once('\t'))
        .map(|(_, path)| path.to_string())
        .collect();
    found.dedup();
    found
}
