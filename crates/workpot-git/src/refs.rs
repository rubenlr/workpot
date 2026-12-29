//! Reads the refs of a repository, as `git for-each-ref` prints them.

use crate::branches::{LocalBranch, RemoteBranch, Skipped, Upstream};
use crate::repo::Repo;
use crate::unattended::printable;
use crate::{Oid, Result};

/// Where git keeps local branches.
pub(crate) const HEADS: &str = "refs/heads/";
/// Where git keeps remote-tracking branches.
pub(crate) const REMOTES: &str = "refs/remotes/";

pub(crate) fn remotes(repo: &Repo) -> Result<Vec<String>> {
    let printed = repo.read(&["remote"])?;
    Ok(String::from_utf8_lossy(&printed)
        .lines()
        .map(str::to_string)
        .collect())
}

/// The name of the ref `refname` to give to git: the short one, unless git would read that as
/// another ref, such as a tag of that name, or as an option.
pub(crate) fn written_name<'n>(history: &git2::Repository, refname: &'n str) -> &'n str {
    let short = refname
        .strip_prefix(HEADS)
        .or_else(|| refname.strip_prefix(REMOTES))
        .unwrap_or(refname);
    let read = history.resolve_reference_from_short_name(short);
    let same = read.is_ok_and(|found| found.name().ok() == Some(refname));
    if same && !short.starts_with('-') {
        short
    } else {
        refname
    }
}

/// The fields of every ref under `prefix`. `None` for a ref that is not valid UTF-8.
fn refs(repo: &Repo, prefix: &str, fields: &str) -> Result<Vec<(String, Option<Vec<String>>)>> {
    let format = format!("--format=%(refname)%00{fields}");
    let printed = repo.read(&["for-each-ref", &format, prefix])?;
    Ok(printed
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| {
            let fields = std::str::from_utf8(line)
                .ok()
                .map(|line| line.split('\0').skip(1).map(str::to_string).collect());
            let name = line.split(|byte| *byte == 0).next().unwrap_or_default();
            (String::from_utf8_lossy(name).into_owned(), fields)
        })
        .collect())
}

/// A remote and the name of its default branch.
type DefaultBranch = (String, String);

/// Every remote-tracking branch, and the default branch of each remote.
pub(crate) fn remote_branches(
    repo: &Repo,
    remotes: &[String],
) -> Result<(Vec<RemoteBranch>, Vec<DefaultBranch>)> {
    let mut branches = Vec::new();
    let mut defaults = Vec::new();
    for (refname, fields) in refs(repo, REMOTES, "%(objectname)%00%(symref)")? {
        let Some([tip, points_to]) = fields.as_deref() else {
            log::warn!(
                "cannot read the remote branch {}: its name is not UTF-8",
                printable(&refname)
            );
            continue;
        };
        let Some((remote, name)) = split_remote(&refname, remotes) else {
            continue;
        };
        if name == "HEAD" {
            let default = split_remote(points_to, remotes)
                .map(|(_, default)| (remote.to_string(), default.to_string()));
            defaults.extend(default);
        } else if points_to.is_empty() {
            branches.push(RemoteBranch {
                remote: remote.to_string(),
                name: name.to_string(),
                tip: Oid::from_str(tip)?,
            });
        }
    }
    Ok((branches, defaults))
}

/// The remote and the branch of a remote-tracking ref. A remote can have a `/` in its name.
pub(crate) fn split_remote<'a>(
    refname: &'a str,
    remotes: &'a [String],
) -> Option<(&'a str, &'a str)> {
    let short = refname.strip_prefix(REMOTES)?;
    remotes
        .iter()
        .filter_map(|remote| {
            let name = short.strip_prefix(remote)?.strip_prefix('/')?;
            Some((remote.as_str(), name))
        })
        .max_by_key(|(remote, _)| remote.len())
}

pub(crate) fn local_branches(repo: &Repo) -> Result<(Vec<LocalBranch>, Vec<Skipped>)> {
    let tracked = tracked_tips(repo)?;
    let format =
        "%(objectname)%00%(symref)%00%(upstream)%00%(upstream:remotename)%00%(upstream:remoteref)";
    let mut local = Vec::new();
    let mut skipped = Vec::new();
    for (refname, fields) in refs(repo, HEADS, format)? {
        let name = refname.strip_prefix(HEADS).unwrap_or(&refname);
        let Some([tip, points_to, tracking, remote, remote_ref]) = fields.as_deref() else {
            skipped.push(Skipped {
                name: name.to_string(),
                reason: "its name or its upstream is not UTF-8".to_string(),
            });
            continue;
        };
        // Another name for a branch, not a branch.
        if !points_to.is_empty() {
            continue;
        }
        let upstream = upstream_of([tracking, remote, remote_ref], &tracked)?;
        local.push(LocalBranch {
            name: name.to_string(),
            tip: Oid::from_str(tip)?,
            upstream,
        });
    }
    Ok((local, skipped))
}

/// The full name and the commit of each remote-tracking branch.
fn tracked_tips(repo: &Repo) -> Result<Vec<(String, String)>> {
    Ok(refs(repo, REMOTES, "%(objectname)")?
        .into_iter()
        .filter_map(|(name, fields)| Some((name, fields?.into_iter().next()?)))
        .collect())
}

/// The remote branch in what `for-each-ref` says of the upstream. `tracked` holds the commit of
/// each remote-tracking branch.
fn upstream_of(
    [tracking, remote, remote_ref]: [&str; 3],
    tracked: &[(String, String)],
) -> Result<Option<Upstream>> {
    // A local branch as the upstream is no remote branch.
    let Some(on_remote) = remote_ref
        .strip_prefix(HEADS)
        .filter(|_| tracking.starts_with(REMOTES))
    else {
        return Ok(None);
    };
    let known = tracked.iter().find(|(name, _)| name == tracking);
    Ok(Some(Upstream {
        remote: remote.to_string(),
        name: on_remote.to_string(),
        tracking: tracking.to_string(),
        tip: known.map(|(_, tip)| Oid::from_str(tip)).transpose()?,
    }))
}
