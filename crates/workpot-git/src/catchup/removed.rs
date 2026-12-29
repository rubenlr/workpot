//! Whether commits that are to be pushed carry what commits held that were taken off the
//! upstream. Ancestry cannot tell it of a commit that was made again, as after `git reset --soft`,
//! so the content is looked at, and a push is refused only for a concrete sign of it: the same
//! file content, deletion or mode, a line of text that was added then, or the very author, date
//! and message.

use crate::repo::Repo;
use crate::{Oid, Result};
use git2::{Commit, Tree};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// A line that is shorter, without the space around it, is too common to be a sign of anything.
const LINE: usize = 12;

/// Larger files are compared as a whole only.
const TEXT: usize = 1 << 20;

/// A file as a tree has it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Entry {
    id: Oid,
    mode: i32,
}

struct Change {
    path: PathBuf,
    old: Option<Entry>,
    new: Option<Entry>,
}

type Identity = (Vec<u8>, Vec<u8>, i64, Vec<u8>);

fn entry(tree: Option<&Tree<'_>>, path: &Path) -> Option<Entry> {
    let found = tree?.get_path(path).ok()?;
    Some(Entry {
        id: found.id(),
        mode: found.filemode(),
    })
}

fn identity(commit: &Commit<'_>) -> Identity {
    let author = commit.author();
    (
        author.name_bytes().to_vec(),
        author.email_bytes().to_vec(),
        author.when().seconds(),
        commit.message_raw_bytes().to_vec(),
    )
}

/// What `commit` changes. For a merge, what is as no parent has it.
fn changes(repo: &Repo, commit: &Commit<'_>) -> Result<Vec<Change>> {
    let tree = commit.tree()?;
    let parents = commit
        .parents()
        .map(|parent| parent.tree())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let diff = repo
        .history()
        .diff_tree_to_tree(parents.first(), Some(&tree), None)?;
    let mut changes = Vec::new();
    for delta in diff.deltas() {
        let Some(path) = delta.new_file().path() else {
            continue;
        };
        let new = entry(Some(&tree), path);
        if parents.iter().skip(1).any(|p| entry(Some(p), path) == new) {
            continue;
        }
        changes.push(Change {
            path: path.to_path_buf(),
            old: entry(parents.first(), path),
            new,
        });
    }
    Ok(changes)
}

/// The lines of a text file, without those that are too short to say anything. Nothing for what
/// is no text, or no file.
fn lines(repo: &Repo, entry: Option<Entry>) -> HashSet<Vec<u8>> {
    let blob = entry.and_then(|entry| repo.history().find_blob(entry.id).ok());
    let Some(blob) = blob.filter(|blob| !blob.is_binary() && blob.size() <= TEXT) else {
        return HashSet::new();
    };
    blob.content()
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|line| line.len() >= LINE && line.iter().any(u8::is_ascii_alphanumeric))
        .map(<[u8]>::to_vec)
        .collect()
}

fn added(repo: &Repo, change: &Change) -> HashSet<Vec<u8>> {
    let mut added = lines(repo, change.new);
    let had = lines(repo, change.old);
    added.retain(|line| !had.contains(line));
    added
}

/// What the upstream and the targets have now.
struct Published<'r> {
    upstream: Tree<'r>,
    /// The content of every file of theirs.
    content: HashSet<Oid>,
    identities: HashSet<Identity>,
}

impl<'r> Published<'r> {
    fn read(repo: &'r Repo, upstream: Oid, targets: &[Oid]) -> Result<Self> {
        let history = repo.history();
        let mut content = HashSet::new();
        for &tip in targets.iter().chain([&upstream]) {
            let tree = history.find_commit(tip)?.tree()?;
            tree.walk(git2::TreeWalkMode::PreOrder, |_, found| {
                content.insert(found.id());
                git2::TreeWalkResult::Ok
            })?;
        }
        let mut walk = history.revwalk()?;
        walk.push(upstream)?;
        for &target in targets {
            walk.hide(target)?;
        }
        let mut identities = HashSet::new();
        for commit in walk {
            identities.insert(identity(&history.find_commit(commit?)?));
        }
        Ok(Self {
            upstream: history.find_commit(upstream)?.tree()?,
            content,
            identities,
        })
    }
}

/// What the removed commits added, changed and deleted.
#[derive(Default)]
struct Removed {
    identities: HashSet<Identity>,
    content: HashSet<Oid>,
    deleted: HashSet<PathBuf>,
    modes: HashSet<(PathBuf, i32)>,
    text: HashMap<PathBuf, HashSet<Vec<u8>>>,
}

impl Removed {
    fn read(repo: &Repo, commits: &[Oid]) -> Result<Self> {
        let history = repo.history();
        let mut removed = Self::default();
        for &commit in commits {
            let commit = history.find_commit(commit)?;
            removed.identities.insert(identity(&commit));
            for change in changes(repo, &commit)? {
                removed.add(repo, change);
            }
        }
        // Nothing is in an empty file.
        removed
            .content
            .retain(|&id| history.find_blob(id).map_or(true, |blob| blob.size() > 0));
        Ok(removed)
    }

    fn add(&mut self, repo: &Repo, change: Change) {
        let Some(new) = change.new else {
            self.deleted.insert(change.path);
            return;
        };
        if change.old.is_none_or(|old| old.id != new.id) {
            self.content.insert(new.id);
        }
        if change.old.is_some_and(|old| old.mode != new.mode) {
            self.modes.insert((change.path.clone(), new.mode));
        }
        let lines = added(repo, &change);
        self.text.entry(change.path).or_default().extend(lines);
    }

    /// Whether `change` makes one of them again, and `published` has not what it makes.
    fn made_again(&self, repo: &Repo, change: &Change, published: &Published<'_>) -> bool {
        let now = entry(Some(&published.upstream), &change.path);
        let Some(new) = change.new else {
            return self.deleted.contains(&change.path) && now.is_some();
        };
        let content = self.content.contains(&new.id) && !published.content.contains(&new.id);
        content || self.has_mode(change, new, now) || self.has_line(repo, change, now)
    }

    fn has_mode(&self, change: &Change, new: Entry, now: Option<Entry>) -> bool {
        change.old.is_some_and(|old| old.mode != new.mode)
            && self.modes.contains(&(change.path.clone(), new.mode))
            && now.is_none_or(|now| now.mode != new.mode)
    }

    fn has_line(&self, repo: &Repo, change: &Change, now: Option<Entry>) -> bool {
        self.text.get(&change.path).is_some_and(|taken| {
            let there = lines(repo, now);
            added(repo, change)
                .iter()
                .any(|line| taken.contains(line) && !there.contains(line))
        })
    }
}

/// Whether `tree` has all that `commit` changed: the same entry, the file gone, or every line
/// that it added.
fn has_changes(repo: &Repo, tree: &Tree<'_>, changes: &[Change]) -> bool {
    changes.iter().all(|change| {
        let now = entry(Some(tree), &change.path);
        let Some(new) = change.new else {
            return now.is_none();
        };
        if now == Some(new) {
            return true;
        }
        let added = added(repo, change);
        !added.is_empty()
            && now.is_some_and(|now| now.mode == new.mode)
            && added.is_subset(&lines(repo, now))
    })
}

/// Those of `removed` whose changes none of the tips `published` has in full: one that was made
/// again there, as by a rebase or a cherry-pick, is not gone.
pub(super) fn still_gone(repo: &Repo, removed: &[Oid], published: &[Oid]) -> Result<Vec<Oid>> {
    let history = repo.history();
    let trees = published
        .iter()
        .map(|&tip| history.find_commit(tip)?.tree())
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut gone = Vec::new();
    for &commit in removed {
        let changes = changes(repo, &history.find_commit(commit)?)?;
        let back = !changes.is_empty() && trees.iter().any(|t| has_changes(repo, t, &changes));
        if !back {
            gone.push(commit);
        }
    }
    Ok(gone)
}

/// Whether one of the commits `pushed` carries what one of `removed` added, changed or deleted,
/// and neither `upstream` nor a target has that now.
pub(super) fn brought_back(
    repo: &Repo,
    pushed: &[Oid],
    removed: &[Oid],
    upstream: Oid,
    targets: &[Oid],
) -> Result<bool> {
    if pushed.is_empty() || removed.is_empty() {
        return Ok(false);
    }
    let published = Published::read(repo, upstream, targets)?;
    let removed = Removed::read(repo, removed)?;
    for &commit in pushed {
        let commit = repo.history().find_commit(commit)?;
        let same = identity(&commit);
        if removed.identities.contains(&same) && !published.identities.contains(&same) {
            return Ok(true);
        }
        let changes = changes(repo, &commit)?;
        if changes
            .iter()
            .any(|change| removed.made_again(repo, change, &published))
        {
            return Ok(true);
        }
    }
    Ok(false)
}
