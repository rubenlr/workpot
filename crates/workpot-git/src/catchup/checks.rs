//! The state of the work tree, and the files that a merge or the way back would overwrite.

use super::file_list::{DiffTotals, NAMED};
use crate::refs::HEADS;
use crate::repo::{Repo, failure, stdout_of};
use crate::unattended::printable_line;
use crate::{Error, Result};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Before a git command that writes the work tree: submodules stay as they are.
pub(super) const KEEP_SUBMODULES: [&str; 2] = ["-c", "submodule.recurse=false"];

/// What the git directory of this work tree holds while an operation is not finished.
const IN_PROGRESS: [(&str, &str); 7] = [
    ("rebase-merge", "rebase"),
    ("rebase-apply", "rebase or `git am`"),
    ("MERGE_HEAD", "merge"),
    ("CHERRY_PICK_HEAD", "cherry-pick"),
    ("REVERT_HEAD", "revert"),
    ("sequencer", "cherry-pick or revert"),
    ("BISECT_LOG", "bisect"),
];

/// The operation that is not finished, if any.
pub(super) fn in_progress(repo: &Repo) -> Option<&'static str> {
    IN_PROGRESS
        .iter()
        .find(|(file, _)| repo.git_dir().join(file).exists())
        .map(|(_, operation)| *operation)
}

/// Whether a rebase or a bisect in this git directory is about `branch`: `HEAD` does not name it
/// then.
pub(super) fn works_on(git_dir: &Path, branch: &str) -> bool {
    let full = format!("{HEADS}{branch}");
    says(git_dir, "rebase-merge/head-name", &full)
        || says(git_dir, "rebase-apply/head-name", &full)
        || says(git_dir, "BISECT_START", branch)
}

/// Whether `file` of this git directory holds `wanted`.
fn says(git_dir: &Path, file: &str, wanted: &str) -> bool {
    std::fs::read_to_string(git_dir.join(file)).is_ok_and(|text| text.trim_end() == wanted)
}

/// The folder of another worktree that has `branch` checked out, or is rebasing it.
pub(super) fn elsewhere(repo: &Repo, branch: &str) -> Result<Option<PathBuf>> {
    let common = repo.history().commondir();
    let mut worktrees = Vec::new();
    // The `HEAD` of a bare repository is no checkout.
    if !repo.config_flag("core.bare")? {
        worktrees.push(common.to_path_buf());
    }
    match std::fs::read_dir(common.join("worktrees")) {
        Ok(entries) => {
            for entry in entries {
                worktrees.push(entry?.path());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let own = std::fs::canonicalize(repo.git_dir())?;
    let head = format!("ref: {HEADS}{branch}");
    for folder in worktrees {
        if std::fs::canonicalize(&folder)? == own {
            continue;
        }
        if says(&folder, "HEAD", &head) || works_on(&folder, branch) {
            return Ok(Some(work_tree_of(&folder)));
        }
    }
    Ok(None)
}

/// The folder that the user works in, for the git directory of a worktree. The git directory
/// itself when it cannot be told.
fn work_tree_of(git_dir: &Path) -> PathBuf {
    // A linked worktree names its `.git` file, which can be relative to the git directory.
    if let Ok(mut link) = std::fs::read(git_dir.join("gitdir")) {
        while link.last() == Some(&b'\n') {
            link.pop();
        }
        let link = git_dir.join(OsString::from_vec(link));
        return link.parent().map_or(link.clone(), Path::to_path_buf);
    }
    git2::Repository::open(git_dir)
        .ok()
        .and_then(|repo| repo.workdir().map(|top| top.components().collect()))
        .unwrap_or_else(|| git_dir.to_path_buf())
}

/// Git must not make up a name or an address from the name of the computer.
pub(super) fn identity(repo: &Repo) -> Result<()> {
    for ident in ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"] {
        let output = repo
            .git()
            .args(["-c", "user.useConfigOnly=true", "var", ident])
            .output()?;
        if !output.status.success() {
            log::debug!("git var {ident}: {}", failure(&output));
            return Err(Error::NoIdentity);
        }
    }
    Ok(())
}

/// `git` at the top of the work tree, so that no path depends on the folder it was started from.
pub(super) fn at_top(repo: &Repo, mut command: Command) -> Command {
    if let Some(top) = repo.work_tree() {
        command.arg("-C").arg(top);
    }
    command
}

/// The user's git, without questions, at the top of the work tree.
pub(super) fn git_at_top(repo: &Repo) -> Command {
    at_top(repo, repo.git())
}

/// The paths that `git ... -z` prints.
pub(super) fn paths(printed: &[u8]) -> Vec<PathBuf> {
    printed
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| PathBuf::from(OsString::from_vec(path.to_vec())))
        .collect()
}

/// The tracked files that are changed or staged. Changes inside a submodule do not count: a
/// merge does not touch them.
pub(super) fn changed(repo: &Repo) -> Result<Vec<PathBuf>> {
    let mut command = git_at_top(repo);
    command.args([
        "status",
        "--porcelain=v1",
        "-z",
        "--no-renames",
        "--untracked-files=no",
        "--ignore-submodules=dirty",
    ]);
    Ok(stdout_of(&mut command)?
        .split(|byte| *byte == 0)
        .filter_map(|entry| entry.get(3..))
        .map(|path| PathBuf::from(OsStr::from_bytes(path)))
        .collect())
}

/// What `git diff` counts of the changes, when there are more files than a message names. A
/// count that git cannot give is no reason to fail: the files are still counted.
pub(super) fn totals_of_many(repo: &Repo, changed: &[PathBuf]) -> Option<DiffTotals> {
    if changed.len() <= NAMED {
        return None;
    }
    let mut command = git_at_top(repo);
    command.args([
        "diff",
        "HEAD",
        "--raw",
        "--numstat",
        "-z",
        "--no-renames",
        "--no-ext-diff",
        "--no-textconv",
        "--ignore-submodules=dirty",
    ]);
    match stdout_of(&mut command) {
        Ok(printed) => Some(totals(&printed)),
        Err(e) => {
            log::warn!("cannot count the changes: {e}");
            None
        }
    }
}

/// Of `git diff --raw --numstat -z`: `:<modes> <objects> <status>` and then the path, for each
/// file, and after them `<added>\t<removed>\t<path>`, with `-` for a binary file.
fn totals(printed: &[u8]) -> DiffTotals {
    let mut totals = DiffTotals::default();
    let mut fields = printed.split(|byte| *byte == 0);
    while let Some(field) = fields.next() {
        if field.first() == Some(&b':') {
            totals.files += 1;
            match field.last() {
                Some(b'A') => totals.added_files += 1,
                Some(b'D') => totals.removed_files += 1,
                _ => {}
            }
            // The path, which may look like anything.
            fields.next();
            continue;
        }
        let mut counts = field.split(|byte| *byte == b'\t').map(|count| {
            std::str::from_utf8(count)
                .ok()
                .and_then(|count| count.parse::<u64>().ok())
                .unwrap_or(0)
        });
        totals.added_lines += counts.next().unwrap_or(0);
        totals.removed_lines += counts.next().unwrap_or(0);
    }
    totals
}

/// The files whose changes git does not look at: `--assume-unchanged` and `--skip-worktree`. In a
/// sparse checkout, a file that is not there is no change.
pub(super) fn hidden(repo: &Repo) -> Result<Vec<PathBuf>> {
    let sparse = repo.config_flag("core.sparsecheckout")?;
    let mut command = git_at_top(repo);
    command.args(["ls-files", "-v", "-z"]);
    let printed = stdout_of(&mut command)?;
    let top = repo.work_tree().unwrap_or(Path::new("."));
    Ok(printed
        .split(|byte| *byte == 0)
        .filter_map(|entry| {
            let (tag, path) = (entry.first()?, entry.get(2..)?);
            let path = Path::new(OsStr::from_bytes(path));
            // A small letter is "assume unchanged", `S` is "skip worktree".
            let marked = tag.is_ascii_lowercase() || *tag == b'S';
            let on_disk = || top.join(path).symlink_metadata().is_ok();
            (marked && (!sparse || on_disk())).then(|| path.to_path_buf())
        })
        .collect())
}

/// Whether git writes down how remote-tracking branches change: it does unless it is told not to.
pub(super) fn keeps_reflogs(repo: &Repo) -> Result<bool> {
    // Git reads it: an empty value is false, a key without `=` is true. Unset, and `always`,
    // which is no boolean, print nothing.
    let output = repo
        .git()
        .args(["config", "--type=bool", "--get", "core.logAllRefUpdates"])
        .output()?;
    Ok(output.stdout.trim_ascii() != b"false")
}

/// Which of `incoming`, files that git is about to create, would replace something that is not
/// tracked. Git does that without a word to an ignored file.
pub(super) fn in_the_way(repo: &Repo, incoming: &[PathBuf]) -> Result<Vec<PathBuf>> {
    if incoming.is_empty() {
        return Ok(Vec::new());
    }
    let mut command = git_at_top(repo);
    command.args(["ls-files", "-z"]);
    let ignore_case = repo.config_flag("core.ignorecase")?;
    let tracked = Tracked {
        top: repo.work_tree().unwrap_or(Path::new(".")),
        ignore_case,
        paths: paths(&stdout_of(&mut command)?)
            .iter()
            .map(|path| folded(path, ignore_case))
            .collect(),
    };
    let mut found = Vec::new();
    for path in incoming {
        if let Some(blocker) = tracked.blocker(path)?
            && !found.contains(&blocker)
        {
            found.push(blocker);
        }
    }
    Ok(found)
}

/// Why git must not create `incoming`: the first of them that is in the way.
pub(super) fn first_in_the_way(repo: &Repo, incoming: &[PathBuf]) -> Result<Option<String>> {
    Ok(in_the_way(repo, incoming)?.first().map(|path| {
        let path = printable_line(&path.to_string_lossy());
        format!("{path} is in the way")
    }))
}

/// As the file system compares it.
fn folded(path: &Path, ignore_case: bool) -> Vec<u8> {
    let bytes = path.as_os_str().as_bytes();
    if ignore_case {
        String::from_utf8_lossy(bytes).to_lowercase().into_bytes()
    } else {
        bytes.to_vec()
    }
}

struct Tracked<'r> {
    top: &'r Path,
    ignore_case: bool,
    paths: HashSet<Vec<u8>>,
}

impl Tracked<'_> {
    fn has(&self, path: &Path) -> bool {
        self.paths.contains(&folded(path, self.ignore_case))
    }

    /// What keeps `path` from being created without loss: a file where a folder has to be, or
    /// something at the path itself.
    fn blocker(&self, path: &Path) -> Result<Option<PathBuf>> {
        let mut folders: Vec<&Path> = path.ancestors().skip(1).collect();
        folders.retain(|folder| !folder.as_os_str().is_empty());
        for folder in folders.iter().rev() {
            match self.top.join(folder).symlink_metadata() {
                Ok(found) if found.is_dir() => {}
                // A tracked file makes way for the folder; git sees to its changes.
                Ok(_) => return Ok((!self.has(folder)).then(|| folder.to_path_buf())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e.into()),
            }
        }
        match self.top.join(path).symlink_metadata() {
            Ok(found) if found.is_dir() => self.untracked_in(path),
            Ok(_) => Ok((!self.has(path)).then(|| path.to_path_buf())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The first file in `folder` that is not tracked: the folder makes way for a file.
    fn untracked_in(&self, folder: &Path) -> Result<Option<PathBuf>> {
        for entry in std::fs::read_dir(self.top.join(folder))? {
            let entry = entry?;
            let path = folder.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                if let Some(found) = self.untracked_in(&path)? {
                    return Ok(Some(found));
                }
            } else if !self.has(&path) {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }
}
