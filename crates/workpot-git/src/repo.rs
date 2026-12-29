//! The repository that a command works on.

use crate::unattended::{forbid_questions, git, git_in, prepare_git_command, printable};
use crate::{Error, Oid, Result};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The oldest git with every option that this library uses: `patch-id --verbatim` is the newest.
/// `catchup` needs `merge-tree --write-tree` and `rebase --no-update-refs`, of git 2.38, and
/// `merge -s ort`, of git 2.33.
pub const MIN_GIT_VERSION: (u32, u32) = (2, 39);

/// The exit status of `git config --get-regexp` when no key matches.
const NO_KEY_MATCHES: i32 = 1;

/// A repository, found once. The commands that are run in it later do not look at `GIT_DIR` or
/// `GIT_WORK_TREE` again.
pub struct Repo {
    start: PathBuf,
    git_dir: PathBuf,
    work_tree: Option<PathBuf>,
    history: git2::Repository,
}

impl Repo {
    /// Find the repository as `git -C <folder>` does, with `GIT_DIR` and `GIT_WORK_TREE`.
    ///
    /// # Errors
    ///
    /// When git is too old, when there is no repository, and for a shallow clone.
    pub fn discover(folder: &Path) -> Result<Self> {
        require_git_version(&text_of(git().arg("version"))?)?;
        let start = std::path::absolute(folder)?;
        let git_dir = find_git_dir(&start)?;
        let work_tree = find_work_tree(&start)?;
        let history = git2::Repository::open(&git_dir)?;
        Ok(Self {
            start,
            git_dir,
            work_tree,
            history,
        })
    }

    /// The repository of the worktree in `folder`, which is named: `GIT_DIR` and
    /// `GIT_WORK_TREE` of this process do not count.
    pub(crate) fn open_at(folder: &Path) -> Result<Self> {
        let found =
            text_of(git_in(folder).args(["rev-parse", "--show-toplevel", "--absolute-git-dir"]))?;
        let (top, git_dir) = found.split_once('\n').unwrap_or_default();
        // A folder that has lost its `.git` file is taken for what is around it.
        if std::fs::canonicalize(top)? != std::fs::canonicalize(folder)? {
            return Err(Error::Git("it is not a worktree any more".to_string()));
        }
        let git_dir = PathBuf::from(git_dir.strip_suffix('\n').unwrap_or(git_dir));
        let history = git2::Repository::open(&git_dir)?;
        Ok(Self {
            start: folder.to_path_buf(),
            git_dir,
            work_tree: Some(PathBuf::from(top)),
            history,
        })
    }

    #[must_use]
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// `None` for a bare repository.
    #[must_use]
    pub fn work_tree(&self) -> Option<&Path> {
        self.work_tree.as_deref()
    }

    /// `git` in this repository, prepared so that it cannot ask anything.
    #[must_use]
    pub fn git(&self) -> Command {
        let mut command = self.git_for_the_user();
        forbid_questions(&mut command);
        command
    }

    /// `git` in this repository that keeps the terminal, so that it can ask for a passphrase and
    /// Ctrl-C reaches it.
    #[must_use]
    pub fn git_for_the_user(&self) -> Command {
        let mut command = Command::new("git");
        prepare_git_command(&mut command, "git");
        command
            .arg("-C")
            .arg(&self.start)
            .arg("--git-dir")
            .arg(&self.git_dir);
        if let Some(work_tree) = &self.work_tree {
            command.arg("--work-tree").arg(work_tree);
        }
        command
    }

    /// For reading commits and reflogs without a process each.
    pub(crate) fn history(&self) -> &git2::Repository {
        &self.history
    }

    /// Whether the repository has `commit`: a reflog names zero, and commits that are pruned.
    pub(crate) fn has_commit(&self, commit: Oid) -> bool {
        !commit.is_zero() && self.history.find_commit(commit).is_ok()
    }

    /// Whether `commit` is `tip`, or one of those before it.
    pub(crate) fn contains(&self, tip: Oid, commit: Oid) -> Result<bool> {
        Ok(tip == commit || self.history.graph_descendant_of(tip, commit)?)
    }

    /// A yes or no of the config. No when it is not set.
    pub(crate) fn config_flag(&self, key: &str) -> Result<bool> {
        match self.history.config()?.get_bool(key) {
            Ok(value) => Ok(value),
            Err(e) if e.code() == git2::ErrorCode::NotFound => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// The standard output of a git command that only reads.
    pub(crate) fn read(&self, args: &[&str]) -> Result<Vec<u8>> {
        stdout_of(self.git().args(args))
    }

    /// Every value of the config keys that match, as `(key, value)`, in the order git reads them.
    pub(crate) fn config(&self, key_regex: &str) -> Result<Vec<(String, String)>> {
        Ok(self
            .config_in(&[], key_regex, "")?
            .into_iter()
            .map(|(key, value)| (key, String::from_utf8_lossy(&value).into_owned()))
            .collect())
    }

    /// As [`Self::config`], only what the config of the repository itself says. A key without `=`,
    /// which git reads as true, has the value `true`, so that it can be written again. A value
    /// keeps its bytes: it does not have to be UTF-8.
    pub(crate) fn local_config(&self, key_regex: &str) -> Result<Vec<(String, OsString)>> {
        Ok(self
            .config_in(&["--local"], key_regex, "true")?
            .into_iter()
            .map(|(key, value)| (key, OsString::from_vec(value)))
            .collect())
    }

    fn config_in(
        &self,
        scope: &[&str],
        key_regex: &str,
        implicit: &str,
    ) -> Result<Vec<(String, Vec<u8>)>> {
        let output = self
            .git()
            .arg("config")
            .args(scope)
            .args(["--null", "--get-regexp", key_regex])
            .output()?;
        if output.status.code() == Some(NO_KEY_MATCHES) {
            return Ok(Vec::new());
        }
        if !output.status.success() {
            return Err(failure(&output));
        }
        Ok(config_entries(&output.stdout, implicit))
    }
}

/// What `git config --null --get-regexp` prints, as `(key, value)`. `implicit` is the value of a
/// key without `=`.
fn config_entries(printed: &[u8], implicit: &str) -> Vec<(String, Vec<u8>)> {
    printed
        .split_inclusive(|byte| *byte == 0)
        .map(|entry| {
            let entry = entry.strip_suffix(&[0]).unwrap_or(entry);
            let mut parts = entry.splitn(2, |byte| *byte == b'\n');
            let key = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
            let value = parts.next().unwrap_or(implicit.as_bytes());
            (key, value.to_vec())
        })
        .collect()
}

/// Unlike [`git`], keeps `GIT_DIR` and `GIT_WORK_TREE`. It also keeps `safe.bareRepository` of the
/// user: a bare repository inside a clone has a config of its own, which can run commands.
fn discovery(start: &Path) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(start);
    forbid_questions(&mut command);
    command
}

/// The git directory of the repository at `start`. A shallow clone is an error.
fn find_git_dir(start: &Path) -> Result<PathBuf> {
    let found = text_of(discovery(start).args([
        "rev-parse",
        "--is-shallow-repository",
        "--absolute-git-dir",
    ]))?;
    // The path is the rest: it can hold a line break.
    let (shallow, git_dir) = found.split_once('\n').unwrap_or_default();
    if shallow == "true" {
        return Err(Error::Shallow);
    }
    Ok(PathBuf::from(git_dir.strip_suffix('\n').unwrap_or(git_dir)))
}

fn find_work_tree(start: &Path) -> Result<Option<PathBuf>> {
    // Fails where there is no work tree, such as in a bare repository.
    let top = discovery(start)
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    Ok(top
        .status
        .success()
        .then(|| PathBuf::from(String::from_utf8_lossy(&top.stdout).trim_end_matches('\n'))))
}

/// The standard output of a command that has to succeed.
pub(crate) fn stdout_of(command: &mut Command) -> Result<Vec<u8>> {
    let output = command.output()?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    Err(failure(&output))
}

fn text_of(command: &mut Command) -> Result<String> {
    Ok(String::from_utf8_lossy(&stdout_of(command)?).into_owned())
}

pub(crate) fn failure(output: &Output) -> Error {
    let said = printable(&String::from_utf8_lossy(&output.stderr));
    if said.is_empty() {
        return Error::Git(format!("git failed: {}", output.status));
    }
    Error::Git(said)
}

/// A version that cannot be read is too old: what git does then is not known.
fn require_git_version(printed: &str) -> Result<()> {
    let found = printed.split_whitespace().nth(2).unwrap_or_default();
    let mut numbers = found.split('.').map(str::parse::<u32>);
    let version = match (numbers.next(), numbers.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => Some((major, minor)),
        _ => None,
    };
    if version.is_some_and(|version| version >= MIN_GIT_VERSION) {
        return Ok(());
    }
    let (major, minor) = MIN_GIT_VERSION;
    Err(Error::GitTooOld {
        found: printable(found),
        needed: format!("{major}.{minor}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_new_enough_git_is_used() {
        for printed in [
            "git version 2.39.0",
            "git version 2.54.0 (Apple Git-157)\n",
            "git version 3.0",
        ] {
            assert!(require_git_version(printed).is_ok(), "{printed}");
        }
        for printed in ["git version 2.38.9", "git version 1.99.0", "", "nonsense"] {
            let error = require_git_version(printed).expect_err(printed);
            assert!(error.to_string().contains("2.39"), "{error}");
        }
    }
}
