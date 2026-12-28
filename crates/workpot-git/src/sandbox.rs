//! An empty bare repository in a temporary folder that reads the objects of the real one. What
//! proves that work landed runs here: no config and no attributes of the user, the system or the
//! repository can change it, and what a simulated merge writes does not reach the real one.

use crate::repo::{failure, stdout_of};
use crate::unattended::read_all;
use crate::{Oid, Result};
use std::ffi::OsString;
use std::fs::File;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The exit status of `git merge-tree` when the merge has conflicts.
const CONFLICT: i32 = 1;

/// The same plumbing command for both sides of a comparison, so that the diffs are alike.
const DIFF: [&str; 8] = [
    "diff-tree",
    "-r",
    "-p",
    "--no-renames",
    "--no-ext-diff",
    "--no-textconv",
    "--binary",
    "--full-index",
];

/// The exact patch-id of a diff. Two diffs that differ in whitespace have different ones.
pub(crate) type PatchId = String;

pub(crate) struct Sandbox {
    dir: tempfile::TempDir,
    alternates: OsString,
}

impl Sandbox {
    /// `objects` is the object folder of the real repository.
    pub(crate) fn new(objects: &Path) -> Result<Self> {
        let sandbox = Self {
            // Simulated merges write file contents here: nobody else may read them, and the
            // temporary folder can be shared.
            dir: tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()?,
            alternates: quoted(objects),
        };
        // Without a template: one could bring `info/attributes`.
        let mut init = sandbox.bare_git();
        init.args(["init", "--quiet", "--bare", "--template="])
            .arg(sandbox.repository());
        stdout_of(&mut init)?;
        Ok(sandbox)
    }

    fn repository(&self) -> PathBuf {
        self.dir.path().join("repo.git")
    }

    /// `git` that sees nothing of the config of anybody.
    fn bare_git(&self) -> Command {
        let mut command = Command::new("git");
        // `GIT_CONFIG_PARAMETERS`, `GIT_ATTR_SOURCE` and their like.
        for (name, _) in std::env::vars_os() {
            if name.as_bytes().starts_with(b"GIT_") && name != "GIT_EXEC_PATH" {
                command.env_remove(name);
            }
        }
        // Nothing here can ask a question. The command stays in the process group of this process,
        // so that Ctrl-C ends it too.
        command.stdin(Stdio::null());
        command
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            // A partial clone must not make this a use of the network.
            .env("GIT_NO_LAZY_FETCH", "1");
        command
    }

    fn git(&self) -> Command {
        let mut command = self.bare_git();
        command
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &self.alternates)
            .arg("--git-dir")
            .arg(self.repository());
        command
    }

    /// The tree of a merge of the two commits. `None` when it has conflicts.
    pub(crate) fn merge_tree(&self, ours: Oid, theirs: Oid) -> Result<Option<Oid>> {
        let output = self
            .git()
            .args(["merge-tree", "--write-tree"])
            .args([ours.to_string(), theirs.to_string()])
            .output()?;
        // Git prints a tree also when there is a conflict.
        if output.status.code() == Some(CONFLICT) {
            return Ok(None);
        }
        if !output.status.success() {
            return Err(failure(&output));
        }
        let printed = String::from_utf8_lossy(&output.stdout);
        let tree = printed.lines().next().unwrap_or_default();
        Ok(Some(Oid::from_str(tree)?))
    }

    /// The tree that applying what `commit` changed since `parent` gives on `onto`, a tree.
    /// `None` when that has conflicts. Whitespace counts.
    pub(crate) fn applied(&self, onto: Oid, parent: Oid, commit: Oid) -> Result<Option<Oid>> {
        // A commit of that tree on the same parent, so that the parent is the merge base.
        let mut ours = self.git();
        ours.args([
            "-c",
            "user.name=sandbox",
            "-c",
            "user.email=sandbox@invalid",
        ])
        .args(["commit-tree", &onto.to_string(), "-m", "onto"])
        .args(["-p", &parent.to_string()]);
        let printed = stdout_of(&mut ours)?;
        let ours = Oid::from_str(String::from_utf8_lossy(&printed).trim())?;
        self.merge_tree(ours, commit)
    }

    /// The paths that differ between two commits.
    pub(crate) fn changed_paths(&self, old: Oid, new: Oid) -> Result<Vec<PathBuf>> {
        let mut command = self.git();
        command
            .args(["diff-tree", "-r", "-z", "--no-renames", "--name-only"])
            .args([old.to_string(), new.to_string()]);
        Ok(stdout_of(&mut command)?
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| PathBuf::from(OsString::from_vec(path.to_vec())))
            .collect())
    }

    /// The patch-id of the whole change from one commit to another. `None` when git gives none.
    pub(crate) fn patch_id_between(&self, old: Oid, new: Oid) -> Result<Option<PatchId>> {
        let mut diff = self.git();
        diff.args(DIFF).args([old.to_string(), new.to_string()]);
        Ok(self.patch_ids(diff)?.into_iter().next().map(|(id, _)| id))
    }

    /// The patch-id of each commit, with one process for the diffs and one for the ids. A commit
    /// for which git gives none, such as an empty one, is left out.
    pub(crate) fn patch_ids_of(&self, commits: &[Oid]) -> Result<Vec<(PatchId, Oid)>> {
        let mut list = tempfile::NamedTempFile::new_in(self.dir.path())?;
        for commit in commits {
            writeln!(list, "{commit}")?;
        }
        let mut diff = self.git();
        diff.args(DIFF)
            .args(["--stdin", "--root"])
            .stdin(File::open(list.path())?);
        self.patch_ids(diff)
    }

    /// Pipe what `diff` prints through `git patch-id`. Each line is an id and its commit, which is
    /// zero for a diff without one.
    fn patch_ids(&self, mut diff: Command) -> Result<Vec<(PatchId, Oid)>> {
        // A file, so that `diff` cannot block on what nobody reads yet.
        let mut complaints = tempfile::tempfile_in(self.dir.path())?;
        diff.stdout(Stdio::piped()).stderr(complaints.try_clone()?);
        let mut child = diff.spawn()?;
        let mut ids = self.git();
        ids.args(["patch-id", "--verbatim"]);
        if let Some(printed) = child.stdout.take() {
            ids.stdin(printed);
        }
        let read = ids.output();
        // Closes this end of the pipe, so that `diff` cannot wait for a reader that is gone.
        drop(ids);
        let status = child.wait()?;
        let output = read?;
        if !status.success() {
            return Err(failure(&std::process::Output {
                status,
                stdout: Vec::new(),
                stderr: read_all(&mut complaints)?,
            }));
        }
        if !output.status.success() {
            return Err(failure(&output));
        }
        ids_and_commits(&output.stdout)
    }
}

/// What `git patch-id` prints.
fn ids_and_commits(printed: &[u8]) -> Result<Vec<(PatchId, Oid)>> {
    String::from_utf8_lossy(printed)
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(id, commit)| Ok((id.to_string(), Oid::from_str(commit)?)))
        .collect()
}

/// A path as an entry of `GIT_ALTERNATE_OBJECT_DIRECTORIES`. Git reads an entry that starts with a
/// quote as a C string, so that it can hold a `:`.
pub(crate) fn quoted(path: &Path) -> OsString {
    let mut entry = vec![b'"'];
    for byte in path.as_os_str().as_bytes() {
        match byte {
            b'"' | b'\\' => entry.extend([b'\\', *byte]),
            b'\n' => entry.extend(*b"\\n"),
            _ => entry.push(*byte),
        }
    }
    entry.push(b'"');
    OsString::from_vec(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> Sandbox {
        Sandbox::new(Path::new("/nonexistent/objects")).expect("sandbox")
    }

    #[test]
    fn nobody_else_can_read_what_a_merge_writes() {
        let sandbox = sandbox();
        let folder = std::fs::metadata(sandbox.dir.path()).expect("metadata");
        assert_eq!(folder.permissions().mode() & 0o777, 0o700);
    }

    #[test]
    fn ctrl_c_reaches_what_runs_here() {
        // An alias stands for a git command: it prints the process group that it runs in.
        let mut command = sandbox().git();
        command.args(["-c", "alias.group=!ps -o pgid= -p $$", "group"]);
        let printed = stdout_of(&mut command).expect("ps");
        assert_eq!(
            String::from_utf8_lossy(&printed).trim(),
            rustix::process::getpgrp().as_raw_nonzero().to_string()
        );
    }

    #[test]
    fn a_path_is_one_entry_whatever_it_holds() {
        let entry = quoted(Path::new("/a:b/\"c\"\\d\ne"));
        assert_eq!(entry, OsString::from(r#""/a:b/\"c\"\\d\ne""#));
    }
}
