//! Merges as git will do them, with the config, the attributes and the merge drivers of the user,
//! and without a change to the repository: what they write goes to an object folder of its own.

use super::checks::{git_at_top, paths};
use crate::repo::{Repo, failure, stdout_of};
use crate::sandbox::quoted;
use crate::{Oid, Result};
use std::os::unix::fs::PermissionsExt;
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
            // Merged file contents are written here: nobody else may read them, and the
            // temporary folder can be shared.
            objects: tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()?,
        })
    }

    fn git(&self, repo: &Repo) -> Command {
        let mut command = git_at_top(repo);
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
    pub(super) fn commit(&self, repo: &Repo, tree: Oid, parents: &[Oid]) -> Result<Oid> {
        let mut command = self.git(repo);
        command.args(["commit-tree", &tree.to_string(), "-m", "simulated"]);
        for parent in parents {
            command.args(["-p", &parent.to_string()]);
        }
        let printed = stdout_of(&mut command)?;
        Ok(Oid::from_str(String::from_utf8_lossy(&printed).trim())?)
    }

    /// Let `history` read what is written here, for the commits that are only simulated.
    pub(super) fn show_to(&self, history: &git2::Repository) -> Result<()> {
        let folder = self.objects.path().to_str();
        let folder = folder.ok_or_else(|| {
            crate::Error::Git("the temporary folder is not named in UTF-8".to_string())
        })?;
        history.odb()?.add_disk_alternate(folder)?;
        Ok(())
    }

    /// What [`Self::added`] gives for a rebase: from `from` to the new base `onto`, and then for
    /// each of `commits` that is replayed.
    pub(super) fn added_by_replay(
        &self,
        repo: &Repo,
        from: Oid,
        onto: Oid,
        commits: &[Oid],
    ) -> Result<Vec<PathBuf>> {
        let mut incoming = self.added(repo, from, onto)?;
        for &commit in commits {
            let parent = repo.history().find_commit(commit)?.parent_id(0)?;
            incoming.extend(self.added(repo, parent, commit)?);
        }
        Ok(incoming)
    }

    /// The files that `new`, a commit or a tree, has and `old` does not, and those that are of
    /// another type there, such as a file where a submodule was: git removes its folder with
    /// everything in it.
    pub(super) fn added(&self, repo: &Repo, old: Oid, new: Oid) -> Result<Vec<PathBuf>> {
        let mut command = self.git(repo);
        command
            .args(["diff-tree", "-r", "-z", "--no-renames", "--name-only"])
            .arg("--diff-filter=AT")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_else_can_read_what_a_simulated_merge_writes() {
        let simulation = Simulation::new().expect("folder");

        let mode = std::fs::metadata(simulation.objects.path())
            .expect("folder")
            .permissions()
            .mode();

        assert_eq!(mode & 0o777, 0o700);
    }
}
