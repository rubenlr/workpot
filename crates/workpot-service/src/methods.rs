//! Runs the methods. Every handler takes the catalog for itself, because a sync and whatever must
//! not run beside one first need their turn.

mod failure;
mod merge_requests;

use crate::protocol::{
    BranchList, BranchParams, ConvertParams, Empty, ErrorBody, ExcludeList, ExcludeParams, Hello,
    HideBranchParams, IncomingRequest, PROTOCOL_VERSION, PathParams, Paths, Problem,
    RemoteNameParams, RemoteSourceList, RemoveRootParams, RepoList, RepoParams, ResolvedRepo,
    RootList, SetAliasParams, SetNotesParams, SetPinnedParams, SetRemoteParams, Status,
    SwitchedWorktree, SyncBranchParams, SyncParams, SyncStatus, TagList, TagParams,
    UnclonedRepoList, error_code, method, problem_code,
};
use crate::server::Shared;
use crate::turns::{Scope, SyncRequest};
use failure::Failure;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use workpot_core::services::catalog_status::{CatalogStatus, FailedClone, SyncResult};
use workpot_core::services::launch;
use workpot_core::{
    AppState, RepoTurn, SyncDirection, WorkpotError, resolve_repo_identifier, sync_branch,
};

type Outcome = Result<Value, ErrorBody>;

/// Tells whether the client still waits for the answer. Asked before work that has waited for its
/// turn and that a client would not expect to happen after it gave up.
type Wanted<'a> = &'a dyn Fn() -> bool;

/// Run one method. Stopping the service is up to the connection, after it has answered.
pub(crate) fn call(shared: &Shared, request: &IncomingRequest<'_>, wanted: Wanted<'_>) -> Outcome {
    let outcome = dispatch(shared, request, wanted);
    if let Err(error) = &outcome {
        let level = if error.code == error_code::INTERNAL {
            log::Level::Error
        } else {
            log::Level::Warn
        };
        let method = excerpt(&request.method, 100);
        log::log!(level, "{method} failed: {}", excerpt(&error.message, 1000));
    }
    outcome
}

/// For the log: both the length and the characters can come from the client.
fn excerpt(text: &str, max_chars: usize) -> String {
    text.chars()
        .take(max_chars)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn dispatch(shared: &Shared, request: &IncomingRequest<'_>, wanted: Wanted<'_>) -> Outcome {
    match request.method.as_str() {
        method::HELLO => hello(shared),
        method::SHUTDOWN => reply(&Empty {}),
        method::PATHS => paths(shared),
        method::STATUS => status(shared),
        method::CONFIG_GET => reply(&shared.state().config_snapshot().or_fail()?),

        method::REPOS_LIST => list_repos(shared),
        method::REPOS_LIST_UNCLONED => list_uncloned_repos(shared),
        method::REPOS_ADD => add_repo(shared, &request.params()?),
        method::REPOS_REMOVE => remove_repo(shared, &request.params()?),
        method::REPOS_CONVERT => convert_repo(shared, &request.params()?, wanted),
        method::REPOS_RESOLVE => resolve_repo(shared, &request.params()?),
        method::REPOS_CLONE => clone_repo(shared, &request.params()?),
        method::REPOS_PREPARE_OPEN => prepare_open(shared, &request.params()?),
        method::REPOS_MARK_OPENED => mark_opened(shared, &request.params()?),
        method::REPOS_SET_PINNED => set_pinned(shared, &request.params()?),
        method::REPOS_SET_ALIAS => set_alias(shared, &request.params()?),
        method::REPOS_SET_NOTES => set_notes(shared, &request.params()?),
        method::REPOS_PULL => pull_or_push(shared, &request.params()?, SyncDirection::Pull, wanted),
        method::REPOS_PUSH => pull_or_push(shared, &request.params()?, SyncDirection::Push, wanted),

        method::BRANCHES_LIST => list_branches(shared, &request.params()?),
        method::BRANCHES_SET_HIDDEN => set_branch_hidden(shared, &request.params()?),
        method::BRANCHES_SWITCH => switch_branch(shared, &request.params()?, wanted),

        method::SYNC_FULL => sync(shared, Scope::Full, request.params()?, wanted),
        method::SYNC_LOCAL => sync(shared, Scope::Local, SyncParams::default(), wanted),
        method::SYNC_REMOTE => sync(shared, Scope::Remote, request.params()?, wanted),

        method::MRS_LIST => merge_requests::list(shared),
        method::MRS_REFRESH => merge_requests::refresh(shared, wanted),

        method::REMOTES_LIST => list_remotes(shared),
        method::REMOTES_ADD => done(shared.state().remotes_add(request.params()?)),
        method::REMOTES_SET => set_remote(shared, request.params()?),
        method::REMOTES_REMOVE => remove_remote(shared, &request.params()?),

        method::EXCLUDES_LIST => list_excludes(shared),
        method::EXCLUDES_REMOVE => remove_exclude(shared, &request.params()?),

        method::ROOTS_LIST => list_roots(shared),
        method::ROOTS_ADD => add_root(shared, &request.params()?, wanted),
        method::ROOTS_REMOVE => remove_root(shared, &request.params()?),

        method::TAGS_LIST => list_tags(shared, &request.params()?),
        method::TAGS_ADD => add_tag(shared, &request.params()?),
        method::TAGS_REMOVE => remove_tag(shared, &request.params()?),

        method::DB_RESET => reset_database(shared, wanted),

        unknown => Err(ErrorBody::new(
            error_code::UNKNOWN_METHOD,
            format!(
                "workpot service {} has no method {unknown:?}",
                crate::version()
            ),
        )),
    }
}

fn hello(shared: &Shared) -> Outcome {
    reply(&Hello {
        service_version: crate::version().to_string(),
        protocol: PROTOCOL_VERSION,
        pid: std::process::id(),
        started_at: shared.started_at,
    })
}

fn paths(shared: &Shared) -> Outcome {
    let state = shared.state();
    reply(&Paths {
        config: state.config_path().to_path_buf(),
        database: state.database_path().to_path_buf(),
    })
}

fn status(shared: &Shared) -> Outcome {
    // First: a sync that ends in between shows twice then, and not nowhere.
    let running = shared.turns.running_sync();
    let merge_request_hosts = shared.background.mrs.describe_hosts(shared).or_fail()?;
    let state = shared.state();
    let catalog = state.catalog_status().or_fail()?;
    let mut problems = problems(&catalog, shared.background.problem());
    if let Some(reason) = state.config_problem() {
        let message =
            format!("config.toml is not in use as it is now, the values from before are: {reason}");
        problems.insert(0, Problem::new(problem_code::CONFIG_INVALID, message));
    }
    let is_enabled = state.config().or_fail()?.notifications.enabled;
    let notifications = shared.background.notifications.describe(is_enabled);
    reply(&Status {
        problems,
        sync: SyncStatus {
            running,
            last_local: catalog.last_local_sync,
            last_remote: catalog.last_remote_syncs,
        },
        catalog: catalog.repos,
        merge_request_hosts: Some(merge_request_hosts),
        notifications: Some(notifications),
    })
}

fn problems(catalog: &CatalogStatus, background: Option<Problem>) -> Vec<Problem> {
    let local = catalog
        .last_local_sync
        .iter()
        .filter(|run| run.status == SyncResult::Error)
        .map(|run| {
            let message = format!("the last local sync failed: {}", reason(&run.error));
            Problem::new(problem_code::LOCAL_SYNC_FAILED, message)
        });
    let remote = catalog
        .last_remote_syncs
        .iter()
        .filter(|run| run.status == Some(SyncResult::Error))
        .map(|run| {
            let (remote, reason) = (&run.remote, reason(&run.error));
            let message = format!("the last sync of remote {remote} failed: {reason}");
            Problem::new(problem_code::REMOTE_SYNC_FAILED, message)
        });
    let clones = catalog
        .failed_clones
        .chunk_by(|one, other| one.remote == other.remote)
        .filter_map(clone_problem);
    local
        .chain(remote)
        .chain(clones)
        .chain(background)
        .collect()
}

/// One for each remote source. It can have hundreds of repos that all fail for the same reason.
fn clone_problem(failed: &[FailedClone]) -> Option<Problem> {
    let FailedClone {
        remote,
        full_path,
        reason,
    } = failed.first()?;
    let more = match failed.len() - 1 {
        0 => String::new(),
        others => format!(" (and {others} more)"),
    };
    let message = format!("could not clone {full_path} of remote {remote}{more}: {reason}");
    Some(Problem::new(problem_code::CLONE_FAILED, message))
}

fn reason(error: &Option<String>) -> &str {
    error.as_deref().unwrap_or("no reason recorded")
}

fn list_repos(shared: &Shared) -> Outcome {
    let repos = shared.state().list_repos().or_fail()?;
    reply(&RepoList { repos })
}

fn list_uncloned_repos(shared: &Shared) -> Outcome {
    let repos = shared.state().list_remote_only().or_fail()?;
    reply(&UnclonedRepoList { repos })
}

fn add_repo(shared: &Shared, params: &PathParams) -> Outcome {
    reply(&shared.state().register_manual(&params.path).or_fail()?)
}

fn remove_repo(shared: &Shared, params: &PathParams) -> Outcome {
    done(shared.state().remove_repo(&params.path))
}

fn convert_repo(shared: &Shared, params: &ConvertParams, wanted: Wanted<'_>) -> Outcome {
    let convert = || {
        let state = shared.state();
        let converted = state.convert_repo(&params.path, params.to, params.dry_run);
        reply(&converted.or_fail()?)
    };
    if params.dry_run {
        return convert();
    }
    // Needs both turns, and holding one while it waits for the other would hold up others.
    loop {
        drop(repo_turn(shared, &params.path, wanted)?);
        let mut is_busy = false;
        let outcome = shared.turns.alone(None, wanted, || {
            if let Some(_turn) = RepoTurn::take_if_free(&params.path) {
                convert()
            } else {
                is_busy = true;
                Err(ErrorBody::cancelled())
            }
        });
        if !is_busy {
            return outcome;
        }
    }
}

fn resolve_repo(shared: &Shared, params: &RepoParams) -> Outcome {
    let path = resolve(&shared.state(), &params.repo, params.path.as_deref())?;
    reply(&ResolvedRepo { path })
}

fn clone_repo(shared: &Shared, params: &RepoParams) -> Outcome {
    reply(&shared.state().clone_remote(&params.repo).or_fail()?)
}

fn prepare_open(shared: &Shared, params: &RepoParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    let target = launch::prepare_open(&state, &path)
        .map_err(|reason| ErrorBody::new(error_code::OPEN_FAILED, reason))?;
    reply(&target)
}

fn mark_opened(shared: &Shared, params: &PathParams) -> Outcome {
    done(shared.state().touch_last_opened_at(&params.path))
}

fn set_pinned(shared: &Shared, params: &SetPinnedParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    done(state.set_pin(&path, params.pinned))
}

fn set_alias(shared: &Shared, params: &SetAliasParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    done(state.set_alias(&path, params.alias.as_deref()))
}

fn set_notes(shared: &Shared, params: &SetNotesParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    done(state.set_notes(&path, params.notes.as_deref()))
}

fn pull_or_push(
    shared: &Shared,
    params: &SyncBranchParams,
    direction: SyncDirection,
    wanted: Wanted<'_>,
) -> Outcome {
    let repo = (params.repo.as_str(), params.path.as_deref());
    in_repo_turn(shared, repo, wanted, |state, path| {
        reply(&sync_branch(state, path, params.branch.as_deref(), direction).or_fail()?)
    })
}

fn list_branches(shared: &Shared, params: &RepoParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    let branches = state.list_branches(&path).or_fail()?;
    reply(&BranchList { branches })
}

fn set_branch_hidden(shared: &Shared, params: &HideBranchParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    done(state.set_branch_hidden(&path, &params.branch, params.hidden))
}

fn switch_branch(shared: &Shared, params: &BranchParams, wanted: Wanted<'_>) -> Outcome {
    let repo = (params.repo.as_str(), params.path.as_deref());
    in_repo_turn(shared, repo, wanted, |state, path| {
        let folder = state.checkout_repo_branch(path, &params.branch).or_fail()?;
        reply(&SwitchedWorktree { folder })
    })
}

/// Run `work` on the catalog path of a repo while nobody else changes that repo.
fn in_repo_turn(
    shared: &Shared,
    (repo, path): (&str, Option<&Path>),
    wanted: Wanted<'_>,
    work: impl FnOnce(&AppState, &Path) -> Outcome,
) -> Outcome {
    loop {
        let found = resolve(&shared.state(), repo, path)?;
        // Waits without the catalog, which whoever has the turn may need.
        let _turn = repo_turn(shared, Path::new(&found), wanted)?;
        let state = shared.state();
        // A conversion, for example, has moved the repo meanwhile.
        if resolve(&state, repo, path)? == found {
            return work(&state, Path::new(&found));
        }
    }
}

fn repo_turn(shared: &Shared, repo: &Path, wanted: Wanted<'_>) -> Result<RepoTurn, ErrorBody> {
    RepoTurn::wait_while(repo, &|| wanted() && !shared.is_stopping()).ok_or_else(|| {
        if shared.is_stopping() {
            ErrorBody::stopping()
        } else {
            ErrorBody::cancelled()
        }
    })
}

fn sync(shared: &Shared, scope: Scope, params: SyncParams, wanted: Wanted<'_>) -> Outcome {
    let SyncParams { prune_local } = params;
    // First, or this could join a sync that does not know an edit of a moment ago.
    if let Err(e) = shared.state().reload_config() {
        log::warn!("syncing with the configuration from before: {e}");
    }
    let config = shared.state().config_snapshot().or_fail()?;
    let request = SyncRequest {
        scope,
        prune_local,
        config,
    };
    // Nobody expects folders to be deleted after the command was ended.
    let may_start = || !prune_local || wanted();
    shared.turns.sync(request, &may_start, || {
        let state = shared.state();
        match (scope, prune_local) {
            (Scope::Full, false) => reply(&state.run_sync_full().or_fail()?),
            (Scope::Full, true) => reply(&state.run_sync_full_and_prune(wanted).or_fail()?),
            (Scope::Local, _) => reply(&state.run_local_catalog_sync().or_fail()?),
            (Scope::Remote, false) => reply(&state.run_remote_catalog_sync(true).or_fail()?),
            (Scope::Remote, true) => {
                reply(&state.run_remote_catalog_sync_and_prune(wanted).or_fail()?)
            }
        }
    })
}

/// The full sync that nobody has asked for. See [`AppState::run_background_sync`] for
/// `config_edits`.
///
/// [`AppState::run_background_sync`]: workpot_core::AppState::run_background_sync
pub(crate) fn sync_in_background(shared: &Shared, config_edits: u64) -> Result<(), ErrorBody> {
    let outcome = shared.turns.sync_in_background(|wanted| {
        let state = shared.state();
        let summary = state.run_background_sync(config_edits, wanted).or_fail()?;
        for failed in &summary.remote.source_errors {
            log::warn!(
                "background sync of remote {}: {}",
                failed.source,
                failed.message
            );
        }
        reply(&summary)
    });
    outcome.map(|_| ())
}

fn list_remotes(shared: &Shared) -> Outcome {
    let remotes = shared.state().remote_source_statuses().or_fail()?;
    reply(&RemoteSourceList { remotes })
}

fn set_remote(shared: &Shared, params: SetRemoteParams) -> Outcome {
    done(shared.state().remotes_set(&params.name, params.changes))
}

fn remove_remote(shared: &Shared, params: &RemoteNameParams) -> Outcome {
    done(shared.state().remotes_remove(&params.name))
}

fn list_excludes(shared: &Shared) -> Outcome {
    let excludes = shared.state().excludes_list().or_fail()?;
    reply(&ExcludeList { excludes })
}

fn remove_exclude(shared: &Shared, params: &ExcludeParams) -> Outcome {
    done(shared.state().excludes_remove(&params.glob))
}

fn list_roots(shared: &Shared) -> Outcome {
    let roots = shared.state().roots_list().or_fail()?;
    reply(&RootList { roots })
}

fn add_root(shared: &Shared, params: &PathParams, wanted: Wanted<'_>) -> Outcome {
    // Scans the new root, which is a sync.
    shared.turns.alone(Some(Scope::Local), wanted, || {
        reply(&shared.state().roots_add(&params.path).or_fail()?)
    })
}

fn remove_root(shared: &Shared, params: &RemoveRootParams) -> Outcome {
    let state = shared.state();
    done(state.roots_remove(&params.path, params.skip_prune))
}

fn list_tags(shared: &Shared, params: &RepoParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    let tags = state.list_tags_for_repo(&path).or_fail()?;
    reply(&TagList { tags })
}

fn add_tag(shared: &Shared, params: &TagParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    done(state.add_tag(&path, &params.tag))
}

fn remove_tag(shared: &Shared, params: &TagParams) -> Outcome {
    let state = shared.state();
    let path = resolve(&state, &params.repo, params.path.as_deref())?;
    done(state.remove_tag(&path, &params.tag))
}

fn reset_database(shared: &Shared, wanted: Wanted<'_>) -> Outcome {
    shared.turns.alone(None, wanted, || {
        let reset = shared.state_mut(wanted)?.reset_database().or_fail()?;
        shared.background.mrs.start_anew(&shared.background);
        reply(&reset)
    })
}

fn resolve(state: &AppState, repo: &str, path: Option<&Path>) -> Result<String, ErrorBody> {
    resolve_repo_identifier(state, repo, path).or_fail()
}

fn done(result: Result<(), WorkpotError>) -> Outcome {
    result.or_fail()?;
    reply(&Empty {})
}

fn reply(value: &impl Serialize) -> Outcome {
    serde_json::to_value(value)
        .map_err(|e| ErrorBody::new(error_code::INTERNAL, format!("cannot send the result: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_of_a_client_stays_on_one_short_line_of_the_log() {
        assert_eq!(excerpt("a\nb\u{1b}[31mc", 100), "a b [31mc");
        assert_eq!(excerpt("éé", 1), "é");
    }
}
