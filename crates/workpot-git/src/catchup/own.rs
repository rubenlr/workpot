//! Which commits the reflogs show to be the work of a branch, and how a rebase rewrote it. A
//! rebase replays only commits that are shown to be its own: what somebody else made may be the
//! work of a parent that has landed, which must not be made a second time.

use crate::Result;
use crate::branches::{Branches, RemoteBranch, Upstream};
use crate::reflog::{self, Entry};
use crate::refs::{HEADS, REMOTES};
use crate::repo::Repo;
use git2::Oid;
use std::collections::HashSet;

/// The reflog of the local branch `name`, newest first.
pub(super) fn log(repo: &Repo, name: &str) -> Result<Vec<Entry>> {
    reflog::entries(repo, &format!("{HEADS}{name}"))
}

/// The commits that are reachable from `from` and not from `hidden`, oldest first. Nothing when
/// one of them is gone.
pub(super) fn walk(repo: &Repo, from: Oid, hidden: &[Oid]) -> Result<Vec<Oid>> {
    let history = repo.history();
    if !repo.has_commit(from) {
        return Ok(Vec::new());
    }
    let mut walk = history.revwalk()?;
    walk.set_sorting(git2::Sort::TOPOLOGICAL | git2::Sort::REVERSE)?;
    walk.push(from)?;
    for commit in hidden.iter().filter(|commit| repo.has_commit(**commit)) {
        walk.hide(*commit)?;
    }
    Ok(walk.collect::<std::result::Result<_, _>>()?)
}

/// The tips that the own upstream has or had.
fn upstream_tips(
    repo: &Repo,
    upstream: Option<&Upstream>,
    before: &[RemoteBranch],
) -> Result<HashSet<Oid>> {
    let Some(upstream) = upstream else {
        return Ok(HashSet::new());
    };
    let mut tips: HashSet<Oid> = reflog::entries(repo, &upstream.tracking)?
        .into_iter()
        .flat_map(|entry| [entry.old, entry.new])
        .collect();
    tips.extend(upstream.tip);
    tips.extend(
        before
            .iter()
            .filter(|b| format!("{REMOTES}{}/{}", b.remote, b.name) == upstream.tracking)
            .map(|b| b.tip),
    );
    Ok(tips)
}

/// The commit that a rebase put the branch on, when `entry` is the end of one.
pub(super) fn rebased_onto(entry: &Entry) -> Option<Oid> {
    if !entry.rebase_moved() {
        return None;
    }
    let (_, onto) = entry.message.rsplit_once(" onto ")?;
    Oid::from_str(onto).ok()
}

/// The commits that are the work of the branch `name`: made on it, carried there by a rebase of
/// it, or come from its own upstream while it was here. And those made on a protected local
/// branch, which were moved from there. Commits that the branch was created with, or that a
/// reset, `branch -f` or a merge of another branch put on it, are not.
pub(super) fn commits(
    repo: &Repo,
    branches: &Branches,
    name: &str,
    upstream: Option<&Upstream>,
    before: &[RemoteBranch],
) -> Result<HashSet<Oid>> {
    let theirs = upstream_tips(repo, upstream, before)?;
    let mut own = HashSet::new();
    for entry in log(repo, name)? {
        if entry.made_commit() {
            own.insert(entry.new);
        } else if let Some(onto) = rebased_onto(&entry) {
            own.extend(walk(repo, entry.new, &[onto])?);
            // `pull --rebase`, and the update of this command, bring in what the upstream has.
            if theirs.contains(&onto) && !entry.old.is_zero() {
                own.extend(walk(repo, onto, &[entry.old])?);
            }
        } else if entry.message.ends_with(": Fast-forward")
            && !entry.old.is_zero()
            && theirs.contains(&entry.new)
        {
            own.extend(walk(repo, entry.new, &[entry.old])?);
        }
    }
    for branch in &branches.local {
        if branches.is_protected(&branch.name) {
            let made = log(repo, &branch.name)?.into_iter();
            own.extend(made.filter(Entry::made_commit).map(|entry| entry.new));
        }
    }
    Ok(own)
}

/// The tips that the branch had and that the change after them did not keep, as after an amend,
/// a reset, a rebase or a filter. Without those that are pruned.
#[derive(Default)]
pub(super) struct Replaced {
    /// What they hold counts: the branch can still have copies of it.
    pub(super) since: Vec<Oid>,
    /// Replaced before, or when, the branch was last put on a tip of its own upstream, with
    /// nothing of its own on top.
    pub(super) before: Vec<Oid>,
}

pub(super) fn replaced(repo: &Repo, name: &str, upstream: &Upstream) -> Result<Replaced> {
    let theirs = reflog::entries(repo, &upstream.tracking)?;
    // What the upstream was at when the branch was moved, or is now.
    let on_upstream = |entry: &Entry| {
        let then = theirs.iter().find(|change| change.time <= entry.time);
        !entry.made_commit()
            && (upstream.tip == Some(entry.new) || then.is_some_and(|t| t.new == entry.new))
    };
    let mut replaced = Replaced::default();
    let mut adopted = false;
    for entry in log(repo, name)? {
        adopted |= on_upstream(&entry);
        if !repo.has_commit(entry.old) {
            continue;
        }
        if !repo.has_commit(entry.new) || !repo.contains(entry.new, entry.old)? {
            let tips = if adopted {
                &mut replaced.before
            } else {
                &mut replaced.since
            };
            tips.push(entry.old);
        }
    }
    Ok(replaced)
}

/// Whether a rebase of the branch took `commit` off it, and nothing but commits, amends and
/// rebases came after. A reset and an amend alone are no rebase.
pub(super) fn rewritten_by_rebase(repo: &Repo, name: &str, commit: Oid) -> Result<bool> {
    // Newest first.
    for entry in log(repo, name)? {
        if !repo.has_commit(entry.old) || !repo.has_commit(entry.new) {
            return Ok(false);
        }
        if entry.rebase_moved() {
            if repo.contains(entry.old, commit)? && !repo.contains(entry.new, commit)? {
                return Ok(true);
            }
        } else if !entry.amended() && !repo.contains(entry.new, entry.old)? {
            return Ok(false);
        }
    }
    Ok(false)
}
