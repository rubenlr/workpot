use crate::services::remote_prune::PruneReport;
use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorkpotError {
    #[error("config error: {0}")]
    Config(String),

    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("migration error: {0}")]
    Migration(#[from] rusqlite_migration::Error),

    /// Local catalog was written by a newer build and cannot be used (older-schema catalogs
    /// are rebuilt automatically). Callers should point users at upgrading or `workpot db reset`.
    #[error("incompatible catalog database: {0}")]
    IncompatibleDatabase(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("could not resolve platform config/data directories")]
    PathsUnavailable,

    #[error("path is not a git repository: {0}")]
    NotGitRepo(PathBuf),

    #[error("repository already registered: {0}")]
    AlreadyRegistered(String),

    #[error("repository not found: {0}")]
    NotFound(String),

    #[error("invalid path: {0}")]
    InvalidPath(String),

    #[error("git unavailable for path: {0}")]
    GitUnavailable(PathBuf),

    #[error("config limits exceeded: {0}")]
    LimitsExceeded(String),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("pin cap exceeded: max {max} pinned repos")]
    PinCapExceeded { max: u32 },

    #[error("watch root not found: {0}")]
    WatchRootNotFound(String),

    #[error("watch root already exists: {0}")]
    WatchRootAlreadyExists(String),

    #[error("local catalog sync cap exceeded: projected {projected} repos (max {max})")]
    LocalCatalogSyncCapExceeded { projected: u32, max: u32 },

    #[error("conversion preflight failed: {0}")]
    ConversionPreflight(String),

    #[error("conversion failed: {0}")]
    ConversionFailed(String),

    #[error("remote catalog: {0}")]
    Remote(#[from] crate::infra::remote_provider::RemoteError),

    #[error("clone failed: {0}")]
    CloneFailed(String),

    /// The branch exists, but switching to it could lose work or is not possible now.
    #[error("cannot switch branch: {0}")]
    SwitchRefused(String),

    /// A pull or push ran and failed. Holds what it printed, which can be many lines.
    #[error("git failed: {0}")]
    GitFailed(String),

    /// A sync has deleted or kept clones as asked, and failed after that.
    #[error("{cause}\nbefore that, the sync has pruned local clones:\n{report}")]
    FailedAfterPruning {
        cause: Box<WorkpotError>,
        report: PruneReport,
    },

    /// Work that nobody has asked for made way for something else.
    #[error("stopped, because something else had to run")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, WorkpotError>;
