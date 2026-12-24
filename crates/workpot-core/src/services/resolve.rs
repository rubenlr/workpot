//! Find the repo that a user means.

use crate::AppState;
use crate::domain::RepoRecord;
use crate::error::WorkpotError;
use std::ffi::OsStr;
use std::path::Path;
use thiserror::Error;

/// Shown to the user as they are.
#[derive(Debug, Error)]
pub enum ResolveError {
    #[error("repo not found: {0}")]
    NotFound(String),

    /// The message lists every match.
    #[error("{0}")]
    Ambiguous(String),

    #[error("failed to list repos")]
    List(#[source] WorkpotError),

    #[error(transparent)]
    Core(#[from] WorkpotError),
}

/// Resolve a user-supplied repo to its catalog path.
///
/// Matches in this order: exact path, canonical path, alias, name, and then the indexed remote
/// repos that are not cloned; for those the result is the planned clone path. A relative path is
/// looked up from the working directory of this process.
pub fn resolve_repo_identifier(ctx: &AppState, identifier: &str) -> Result<String, ResolveError> {
    let identifier = identifier.trim();
    if identifier.is_empty() {
        return Err(ResolveError::NotFound("(empty identifier)".to_string()));
    }
    let repos = ctx.list_repos().map_err(ResolveError::List)?;

    if let Some(path_key) = match_repo_path_key(&repos, identifier)
        .or_else(|| match_canonical_path_key(&repos, identifier))
    {
        return Ok(path_key);
    }

    let alias_matches: Vec<&RepoRecord> = repos
        .iter()
        .filter(|r| r.alias.as_deref() == Some(identifier))
        .collect();
    if let Some(path_key) = unique_match("alias", identifier, &alias_matches)? {
        return Ok(path_key);
    }

    let name_matches: Vec<&RepoRecord> = repos.iter().filter(|r| r.name == identifier).collect();
    if let Some(path_key) = unique_match("name", identifier, &name_matches)? {
        return Ok(path_key);
    }

    match ctx.resolve_remote_only(identifier)? {
        Some(record) => Ok(record.clone_path.display().to_string()),
        None => Err(ResolveError::NotFound(identifier.to_string())),
    }
}

/// Path key of the single repo in `matches`: `None` when empty, an error listing every
/// candidate when ambiguous. `kind` names the matched field in the message.
fn unique_match(
    kind: &str,
    identifier: &str,
    matches: &[&RepoRecord],
) -> Result<Option<String>, ResolveError> {
    match matches {
        [] => Ok(None),
        [only] => Ok(Some(only.path.display().to_string())),
        many => {
            let mut msg = format!("error: ambiguous repo {kind} '{identifier}'; matches:\n");
            for (i, r) in many.iter().enumerate() {
                msg.push_str(&format!("{}. {}\n", i + 1, r.path.display()));
            }
            msg.push_str("use the full path from 'workpot list'");
            Err(ResolveError::Ambiguous(msg))
        }
    }
}

/// Path key of the repo whose canonical path is `identifier` (absolute, or relative with a separator).
fn match_canonical_path_key(repos: &[RepoRecord], identifier: &str) -> Option<String> {
    let path = Path::new(identifier);
    if !(path.is_absolute() || identifier.contains(std::path::MAIN_SEPARATOR)) {
        return None;
    }
    let canon = path.canonicalize().ok()?;
    repos
        .iter()
        .find(|r| r.path == canon)
        .map(|r| r.path.display().to_string())
}

fn match_repo_path_key(repos: &[RepoRecord], identifier: &str) -> Option<String> {
    let id = OsStr::new(identifier);
    repos
        .iter()
        .find(|r| r.path.as_os_str() == id)
        .map(|r| r.path.display().to_string())
}
