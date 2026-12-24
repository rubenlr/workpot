mod failure;

use crate::protocol::{
    ConvertParams, Empty, ErrorBody, ExcludeList, ExcludeParams, Hello, IncomingRequest,
    PROTOCOL_VERSION, PathParams, Paths, RemoteNameParams, RemoteSourceList, RemoveRootParams,
    RepoList, RepoParams, ResolvedRepo, RootList, SetRemoteParams, TagList, TagParams,
    UnclonedRepoList, error_code, method,
};
use crate::server::Shared;
use crate::turns::{Scope, SyncRequest};
use failure::Failure;
use serde::Serialize;
use serde_json::Value;
use workpot_core::domain::config::RemoteSource;
use workpot_core::services::launch::prepare_open;
use workpot_core::{AppState, resolve_repo_identifier};

type Outcome = Result<Value, ErrorBody>;

/// Run one method. Stopping the service is up to the connection, after it has answered.
pub(crate) fn call(shared: &Shared, request: &IncomingRequest<'_>) -> Outcome {
    let outcome = dispatch(shared, request);
    if let Err(error) = &outcome {
        let level = if error.code == error_code::INTERNAL {
            log::Level::Error
        } else {
            log::Level::Warn
        };
        // Shortened, because both can hold up to a whole request of the client's text.
        let (method, message) = (&request.method, &error.message);
        log::log!(level, "{method:.100} failed: {message:.1000}");
    }
    outcome
}

fn dispatch(shared: &Shared, request: &IncomingRequest<'_>) -> Outcome {
    match request.method.as_str() {
        method::HELLO => reply(&Hello {
            service_version: crate::version().to_string(),
            protocol: PROTOCOL_VERSION,
            pid: std::process::id(),
            started_at: shared.started_at,
        }),
        method::SHUTDOWN => done(),
        method::PATHS => {
            let state = shared.state();
            reply(&Paths {
                config: state.config_path().to_path_buf(),
                database: state.database_path().to_path_buf(),
            })
        }
        method::CONFIG_GET => reply(&shared.state().config_snapshot().or_fail()?),

        method::REPOS_LIST => reply(&RepoList {
            repos: shared.state().list_repos().or_fail()?,
        }),
        method::REPOS_LIST_UNCLONED => reply(&UnclonedRepoList {
            repos: shared.state().list_remote_only().or_fail()?,
        }),
        method::REPOS_ADD => {
            let params: PathParams = request.params()?;
            reply(&shared.state().register_manual(&params.path).or_fail()?)
        }
        method::REPOS_REMOVE => {
            let params: PathParams = request.params()?;
            shared.state().remove_repo(&params.path).or_fail()?;
            done()
        }
        method::REPOS_CONVERT => convert(shared, &request.params()?),
        method::REPOS_RESOLVE => {
            let params: RepoParams = request.params()?;
            reply(&ResolvedRepo {
                path: resolve(&shared.state(), &params.repo)?,
            })
        }
        method::REPOS_CLONE => {
            let params: RepoParams = request.params()?;
            reply(&shared.state().clone_remote(&params.repo).or_fail()?)
        }
        method::REPOS_PREPARE_OPEN => {
            let params: RepoParams = request.params()?;
            let state = shared.state();
            let path = resolve(&state, &params.repo)?;
            let target = prepare_open(&state, &path)
                .map_err(|reason| ErrorBody::new(error_code::OPEN_FAILED, reason))?;
            reply(&target)
        }
        method::REPOS_MARK_OPENED => {
            let params: PathParams = request.params()?;
            shared
                .state()
                .touch_last_opened_at(&params.path)
                .or_fail()?;
            done()
        }

        method::SYNC_FULL => sync(shared, Scope::Full),
        method::SYNC_LOCAL => sync(shared, Scope::Local),
        method::SYNC_REMOTE => sync(shared, Scope::Remote),

        method::REMOTES_LIST => reply(&RemoteSourceList {
            remotes: shared.state().remote_source_statuses().or_fail()?,
        }),
        method::REMOTES_ADD => {
            let source: RemoteSource = request.params()?;
            shared.state().remotes_add(source).or_fail()?;
            done()
        }
        method::REMOTES_SET => {
            let params: SetRemoteParams = request.params()?;
            shared
                .state()
                .remotes_set(&params.name, params.changes)
                .or_fail()?;
            done()
        }
        method::REMOTES_REMOVE => {
            let params: RemoteNameParams = request.params()?;
            shared.state().remotes_remove(&params.name).or_fail()?;
            done()
        }

        method::EXCLUDES_LIST => reply(&ExcludeList {
            excludes: shared.state().excludes_list().or_fail()?,
        }),
        method::EXCLUDES_REMOVE => {
            let params: ExcludeParams = request.params()?;
            shared.state().excludes_remove(&params.glob).or_fail()?;
            done()
        }

        method::ROOTS_LIST => reply(&RootList {
            roots: shared.state().roots_list().or_fail()?,
        }),
        method::ROOTS_ADD => {
            let params: PathParams = request.params()?;
            // Scans the new root, which is a sync.
            shared.turns.alone(|| {
                shared.state().roots_add(&params.path).or_fail()?;
                done()
            })
        }
        method::ROOTS_REMOVE => {
            let params: RemoveRootParams = request.params()?;
            shared
                .state()
                .roots_remove(&params.path, params.skip_prune)
                .or_fail()?;
            done()
        }

        method::TAGS_LIST => {
            let params: RepoParams = request.params()?;
            let state = shared.state();
            let path = resolve(&state, &params.repo)?;
            reply(&TagList {
                tags: state.list_tags_for_repo(&path).or_fail()?,
            })
        }
        method::TAGS_ADD => {
            let params: TagParams = request.params()?;
            let state = shared.state();
            let path = resolve(&state, &params.repo)?;
            state.add_tag(&path, &params.tag).or_fail()?;
            done()
        }
        method::TAGS_REMOVE => {
            let params: TagParams = request.params()?;
            let state = shared.state();
            let path = resolve(&state, &params.repo)?;
            state.remove_tag(&path, &params.tag).or_fail()?;
            done()
        }

        // The turn first, so that listing stays possible while this waits for a sync.
        method::DB_RESET => shared
            .turns
            .alone(|| reply(&shared.state_mut().reset_database().or_fail()?)),

        unknown => Err(ErrorBody::new(
            error_code::UNKNOWN_METHOD,
            format!(
                "workpot service {} has no method {unknown:?}",
                crate::version()
            ),
        )),
    }
}

fn resolve(state: &AppState, repo: &str) -> Result<String, ErrorBody> {
    resolve_repo_identifier(state, repo).or_fail()
}

fn convert(shared: &Shared, params: &ConvertParams) -> Outcome {
    let convert = || {
        reply(
            &shared
                .state()
                .convert_repo(&params.path, params.to, params.dry_run)
                .or_fail()?,
        )
    };
    if params.dry_run {
        convert()
    } else {
        // Moves the repo, which a sync would take for a deleted one.
        shared.turns.alone(convert)
    }
}

fn sync(shared: &Shared, scope: Scope) -> Outcome {
    let config = shared.state().config_snapshot().or_fail()?;
    shared.turns.sync(SyncRequest { scope, config }, || {
        let state = shared.state();
        match scope {
            Scope::Full => reply(&state.run_sync_full(true).or_fail()?),
            Scope::Local => reply(&state.run_local_catalog_sync().or_fail()?),
            Scope::Remote => reply(&state.run_remote_catalog_sync(true).or_fail()?),
        }
    })
}

fn reply(value: &impl Serialize) -> Outcome {
    serde_json::to_value(value)
        .map_err(|e| ErrorBody::new(error_code::INTERNAL, format!("cannot send the result: {e}")))
}

fn done() -> Outcome {
    reply(&Empty {})
}
