//! Names that clients see: methods, error codes, events and problem codes.

/// Constants for names that clients see, and `ALL` of them, to check that the documentation
/// describes each one.
macro_rules! names {
    ($($(#[$doc:meta])* $name:ident = $text:literal;)*) => {
        $($(#[$doc])* pub const $name: &str = $text;)*
        pub const ALL: &[&str] = &[$($name),*];
    };
}

/// Method names, with their parameters and result. Without a note, both are
/// [`Empty`](super::Empty).
///
/// Methods that take paths want them absolute.
pub mod method {
    names! {
        /// Returns [`Hello`](crate::protocol::Hello).
        HELLO = "service.hello";
        SHUTDOWN = "service.shutdown";
        /// Returns [`Paths`](crate::protocol::Paths).
        PATHS = "service.paths";
        /// Answers at once, also while a sync runs. Returns [`Status`](crate::protocol::Status).
        STATUS = "service.status";

        /// Returns [`Config`](workpot_core::domain::Config).
        CONFIG_GET = "config.get";

        /// Returns [`RepoList`](crate::protocol::RepoList).
        REPOS_LIST = "repos.list";
        /// Indexed remote repos that are not cloned. Returns
        /// [`UnclonedRepoList`](crate::protocol::UnclonedRepoList).
        REPOS_LIST_UNCLONED = "repos.list_uncloned";
        /// [`PathParams`](crate::protocol::PathParams); returns
        /// [`RepoRecord`](workpot_core::RepoRecord).
        REPOS_ADD = "repos.add";
        /// [`PathParams`](crate::protocol::PathParams).
        REPOS_REMOVE = "repos.remove";
        /// [`ConvertParams`](crate::protocol::ConvertParams); returns
        /// [`ConvertResult`](workpot_core::services::repo_convert::ConvertResult).
        REPOS_CONVERT = "repos.convert";
        /// [`RepoParams`](crate::protocol::RepoParams); returns
        /// [`ResolvedRepo`](crate::protocol::ResolvedRepo).
        REPOS_RESOLVE = "repos.resolve";
        /// Clone an indexed remote repo. [`RepoParams`](crate::protocol::RepoParams), without
        /// `path`; returns [`CloneOutcome`](workpot_core::services::remote_clone::CloneOutcome).
        REPOS_CLONE = "repos.clone";
        /// Resolve a repo, clone it when its source policy allows that, and say what to open.
        /// [`RepoParams`](crate::protocol::RepoParams); returns
        /// [`OpenTarget`](workpot_core::services::launch::OpenTarget).
        REPOS_PREPARE_OPEN = "repos.prepare_open";
        /// Record that a repo was opened. [`PathParams`](crate::protocol::PathParams), with the
        /// `path` that [`REPOS_PREPARE_OPEN`] returned.
        REPOS_MARK_OPENED = "repos.mark_opened";
        /// [`SetPinnedParams`](crate::protocol::SetPinnedParams).
        REPOS_SET_PINNED = "repos.set_pinned";
        /// [`SetAliasParams`](crate::protocol::SetAliasParams).
        REPOS_SET_ALIAS = "repos.set_alias";
        /// [`SetNotesParams`](crate::protocol::SetNotesParams).
        REPOS_SET_NOTES = "repos.set_notes";
        /// Pull a branch where it is checked out. Waits, like [`REPOS_PUSH`], [`BRANCHES_SWITCH`],
        /// [`REPOS_CONVERT`] and the fetch of a sync, until none of them runs on this repo.
        /// [`SyncBranchParams`](crate::protocol::SyncBranchParams); returns
        /// [`SyncedBranch`](workpot_core::SyncedBranch).
        REPOS_PULL = "repos.pull";
        /// Push a local branch. Takes turns like [`REPOS_PULL`].
        /// [`SyncBranchParams`](crate::protocol::SyncBranchParams); returns
        /// [`SyncedBranch`](workpot_core::SyncedBranch).
        REPOS_PUSH = "repos.push";

        /// [`RepoParams`](crate::protocol::RepoParams); returns
        /// [`BranchList`](crate::protocol::BranchList), with the hidden branches.
        BRANCHES_LIST = "branches.list";
        /// [`HideBranchParams`](crate::protocol::HideBranchParams).
        BRANCHES_SET_HIDDEN = "branches.set_hidden";
        /// Takes turns like [`REPOS_PULL`]. [`BranchParams`](crate::protocol::BranchParams);
        /// returns [`SwitchedWorktree`](crate::protocol::SwitchedWorktree).
        BRANCHES_SWITCH = "branches.switch";

        /// Remote sources, then the local catalog.
        /// [`SyncParams`](crate::protocol::SyncParams); returns
        /// [`FullSyncSummary`](workpot_core::services::sync::FullSyncSummary).
        SYNC_FULL = "sync.full";
        /// Returns
        /// [`LocalCatalogSyncSummary`](workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary).
        SYNC_LOCAL = "sync.local";
        /// [`SyncParams`](crate::protocol::SyncParams); returns
        /// [`RemoteSyncSummary`](workpot_core::services::remote_catalog_sync::RemoteSyncSummary).
        SYNC_REMOTE = "sync.remote";

        /// The open MRs as the hosts have told them last. Answers at once and asks no host. Returns
        /// [`MergeRequestList`](crate::protocol::MergeRequestList).
        MRS_LIST = "mrs.list";
        /// Ask all hosts now, except those that limit the requests, and wait for them. A host that
        /// gives no answer is no error. Returns what [`MRS_LIST`] does.
        MRS_REFRESH = "mrs.refresh";

        /// Returns [`RemoteSourceList`](crate::protocol::RemoteSourceList).
        REMOTES_LIST = "remotes.list";
        /// [`RemoteSource`](workpot_core::domain::config::RemoteSource).
        REMOTES_ADD = "remotes.add";
        /// [`SetRemoteParams`](crate::protocol::SetRemoteParams).
        REMOTES_SET = "remotes.set";
        /// [`RemoteNameParams`](crate::protocol::RemoteNameParams).
        REMOTES_REMOVE = "remotes.remove";

        /// Returns [`ExcludeList`](crate::protocol::ExcludeList).
        EXCLUDES_LIST = "excludes.list";
        /// [`ExcludeParams`](crate::protocol::ExcludeParams).
        EXCLUDES_REMOVE = "excludes.remove";

        /// Returns [`RootList`](crate::protocol::RootList).
        ROOTS_LIST = "roots.list";
        /// Add a watch root and scan it. [`PathParams`](crate::protocol::PathParams). Returns
        /// [`LocalCatalogSyncSummary`](workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary).
        ROOTS_ADD = "roots.add";
        /// [`RemoveRootParams`](crate::protocol::RemoveRootParams).
        ROOTS_REMOVE = "roots.remove";

        /// [`RepoParams`](crate::protocol::RepoParams); returns
        /// [`TagList`](crate::protocol::TagList).
        TAGS_LIST = "tags.list";
        /// [`TagParams`](crate::protocol::TagParams).
        TAGS_ADD = "tags.add";
        /// [`TagParams`](crate::protocol::TagParams).
        TAGS_REMOVE = "tags.remove";

        /// Turn the connection into a stream of [`Event`](crate::protocol::Event)s. The service
        /// answers no further request on it. Returns [`Subscribed`](crate::protocol::Subscribed).
        EVENTS_SUBSCRIBE = "events.subscribe";

        /// Delete the catalog and start with an empty one. The configuration stays. Waits for
        /// running requests, such as a clone; others go on until then. Returns
        /// [`DatabaseReset`](workpot_core::infra::store::DatabaseReset).
        DB_RESET = "db.reset";
    }
}

/// Stable values of [`ErrorBody::code`](super::ErrorBody::code). Strings, so that a client can meet
/// a newer one.
pub mod error_code {
    names! {
        /// Not one JSON object with `protocol`, `id` and `method`. The service then disconnects.
        MALFORMED_REQUEST = "malformed_request";
        /// Longer than [`MAX_REQUEST_BYTES`](crate::protocol::MAX_REQUEST_BYTES). The service then
        /// disconnects.
        REQUEST_TOO_LARGE = "request_too_large";
        /// The body also carries `service_version` and `protocol`.
        UNSUPPORTED_PROTOCOL = "unsupported_protocol";
        UNKNOWN_METHOD = "unknown_method";
        /// The parameters do not fit the method.
        INVALID_PARAMS = "invalid_params";
        /// The service then disconnects; try again later.
        TOO_MANY_CONNECTIONS = "too_many_connections";
        /// The connection can still be used for other requests.
        TOO_MANY_SUBSCRIBERS = "too_many_subscribers";
        /// The service is stopping and does not start this request any more.
        STOPPING = "stopping";
        /// The client disconnected before its request could begin.
        CANCELLED = "cancelled";
        /// Nothing that the caller can change, for example a database error.
        INTERNAL = "internal";

        /// No such repo, exclude or remote source.
        NOT_FOUND = "not_found";
        /// Also when a repo name is ambiguous; the message then lists the matches.
        INVALID_INPUT = "invalid_input";
        INVALID_PATH = "invalid_path";
        NOT_A_GIT_REPO = "not_a_git_repo";
        ALREADY_REGISTERED = "already_registered";
        WATCH_ROOT_NOT_FOUND = "watch_root_not_found";
        WATCH_ROOT_ALREADY_EXISTS = "watch_root_already_exists";
        LIMITS_EXCEEDED = "limits_exceeded";
        PIN_CAP_EXCEEDED = "pin_cap_exceeded";
        SYNC_CAP_EXCEEDED = "sync_cap_exceeded";
        CONVERSION_PREFLIGHT = "conversion_preflight";
        CONVERSION_FAILED = "conversion_failed";
        CLONE_FAILED = "clone_failed";
        /// Switching the branch could lose work, or is not possible now.
        SWITCH_REFUSED = "switch_refused";
        /// A pull or push ran and failed. The detail is what it printed.
        GIT_FAILED = "git_failed";
        /// The repo was found but cannot be opened: not cloned, or cloning it failed.
        OPEN_FAILED = "open_failed";
        /// The change would make the configuration invalid.
        INVALID_CONFIG = "invalid_config";
    }
}

/// Stable values of [`Event::event`](super::Event::event). Strings, so that a client can meet a
/// newer one, which it ignores.
///
/// An event says what to read again. It is sent after the change can be read.
pub mod event {
    names! {
        /// A repo came into the catalog. Stands for everything about it.
        REPO_ADDED = "repo.added";
        /// A repo left the catalog. Stands for everything about it.
        REPO_REMOVED = "repo.removed";
        /// A field of the repo in the answer to `repos.list` changed, except `git_refreshed_at`.
        REPO_CHANGED = "repo.changed";
        /// Branches of the repo came, went, moved to another commit, or were hidden or shown.
        BRANCH_CHANGED = "branch.changed";
        /// Worktrees of the repo came or went, or have another branch checked out.
        WORKTREE_CHANGED = "worktree.changed";
        /// Anything in the catalog may have changed, for example because of `db.reset`.
        CATALOG_CHANGED = "catalog.changed";
        /// The configuration has other values, whoever changed them, or a broken `config.toml` was
        /// fixed.
        CONFIG_CHANGED = "config.changed";
        /// `config.toml` cannot be used, for another reason than before. The values from before stay
        /// in use.
        CONFIG_INVALID = "config.invalid";
        /// Carries [`Event::scope`](crate::protocol::Event::scope).
        SYNC_STARTED = "sync.started";
        /// Carries [`Event::scope`](crate::protocol::Event::scope) and
        /// [`Event::ok`](crate::protocol::Event::ok).
        SYNC_FINISHED = "sync.finished";
        /// Something about an MR that `mrs.list` shows has changed on its host, or it came or went.
        /// Carries [`Event::merge_request`](crate::protocol::Event::merge_request).
        MR_CHANGED = "mr.changed";
        /// The client did not keep up. All events up to and including this number may be missing.
        LOST = "events.lost";
        /// Nothing happened for a while. Repeats the number of the event before.
        HEARTBEAT = "events.heartbeat";
    }
}

/// Stable values of [`MergeRequestHost::state`](super::MergeRequestHost::state). Strings, so that a
/// client can meet a newer one.
pub mod host_state {
    names! {
        /// The last poll went well.
        OK = "ok";
        /// Not polled yet.
        PENDING = "pending";
        /// Neither `gh` nor `glab` has a login, or the host does not accept it any more.
        NO_LOGIN = "no_login";
        /// The program that would have the login was not found.
        CLI_MISSING = "cli_missing";
        /// No connection, for example without the VPN.
        UNREACHABLE = "unreachable";
        /// The host wants fewer requests.
        RATE_LIMITED = "rate_limited";
        FAILED = "failed";
    }
}

/// Stable values of [`NotificationStatus::state`](super::NotificationStatus::state). Strings, so that
/// a client can meet a newer one.
pub mod notification_state {
    names! {
        /// The system has taken the last one.
        OK = "ok";
        /// There was none since the service has started.
        PENDING = "pending";
        /// Turned off in the configuration.
        OFF = "off";
        /// The last one could not be shown. Normal on a machine without a desktop.
        FAILED = "failed";
    }
}

/// Stable values of [`Problem::code`](super::Problem::code). Strings, so that a client can meet a
/// newer one.
pub mod problem_code {
    names! {
        /// The last local sync failed.
        LOCAL_SYNC_FAILED = "local_sync_failed";
        /// The last sync of a remote source failed. One problem for each source.
        REMOTE_SYNC_FAILED = "remote_sync_failed";
        /// The last sync could not clone repos of a remote source with `clone_policy = "auto"`.
        /// One problem for each source.
        CLONE_FAILED = "clone_failed";
        /// `config.toml` is missing, empty or invalid, so the values from before stay in use.
        CONFIG_INVALID = "config_invalid";
        /// The changes of some active projects are not noticed at once, for example because the
        /// system watches no more folders. The service looks at them regularly instead.
        PROJECTS_NOT_WATCHED = "projects_not_watched";
        /// The service has another version than the command.
        SERVICE_VERSION_DIFFERS = "service_version_differs";
        /// The service is too old to tell its status.
        SERVICE_OUTDATED = "service_outdated";
        /// The service speaks another protocol than the command.
        SERVICE_INCOMPATIBLE = "service_incompatible";
        /// A service holds the catalog but does not listen on the socket: it is starting or
        /// stopping, or it listens on another one.
        SERVICE_NOT_LISTENING = "service_not_listening";
        /// Something listens on the socket and gives no proper answer in time.
        SERVICE_UNRESPONSIVE = "service_unresponsive";
        /// The command may not or cannot connect to the socket.
        SERVICE_UNREACHABLE = "service_unreachable";
        /// The service answers but could not tell its status, for example because it cannot read
        /// the catalog.
        STATUS_FAILED = "status_failed";
    }
}
