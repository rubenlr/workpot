//! One call per method of the service. Paths must be absolute.

use super::{Client, ClientError};
use crate::protocol::{
    BranchList, BranchParams, ConvertParams, Empty, ExcludeList, ExcludeParams, HideBranchParams,
    MergeRequestList, PROTOCOL_VERSION, PathParams, Paths, RemoteNameParams, RemoteSourceList,
    RemoveRootParams, RepoList, RepoParams, ResolvedRepo, RootList, SetAliasParams, SetNotesParams,
    SetPinnedParams, SetRemoteParams, Status, SwitchedWorktree, SyncBranchParams, SyncParams,
    TagList, TagParams, UnclonedRepoList, method,
};
use std::path::{Path, PathBuf};
use std::time::Duration;
use workpot_core::domain::Config;
use workpot_core::domain::config::RemoteSource;
use workpot_core::infra::store::DatabaseReset;
use workpot_core::services::launch::OpenTarget;
use workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary;
use workpot_core::services::remote_catalog::{RemoteRepoRecord, RemoteSourceStatus};
use workpot_core::services::remote_catalog_sync::RemoteSyncSummary;
use workpot_core::services::remote_clone::CloneOutcome;
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::{ConvertResult, ConvertTarget};
use workpot_core::services::sync::FullSyncSummary;
use workpot_core::{BranchListItem, RepoRecord, SyncedBranch};

type Result<T> = std::result::Result<T, ClientError>;

fn path_params(path: &Path) -> PathParams {
    PathParams {
        path: path.to_path_buf(),
    }
}

fn tag_params(repo: RepoParams, tag: &str) -> TagParams {
    TagParams {
        repo: repo.repo,
        path: repo.path,
        tag: tag.to_string(),
    }
}

fn sync_branch_params(repo: RepoParams, branch: Option<&str>) -> SyncBranchParams {
    SyncBranchParams {
        repo: repo.repo,
        path: repo.path,
        branch: branch.into(),
    }
}

impl Client {
    pub fn paths(&mut self) -> Result<Paths> {
        self.request(method::PATHS, &Empty {})
    }

    /// The one call with a time limit: it is for services that may be in trouble.
    pub fn status(&mut self, timeout: Duration) -> Result<Status> {
        self.call(method::STATUS, &Empty {}, PROTOCOL_VERSION, Some(timeout))
    }

    pub fn config(&mut self) -> Result<Config> {
        self.request(method::CONFIG_GET, &Empty {})
    }

    pub fn list_repos(&mut self) -> Result<Vec<RepoRecord>> {
        let list: RepoList = self.request(method::REPOS_LIST, &Empty {})?;
        Ok(list.repos)
    }

    pub fn list_uncloned_repos(&mut self) -> Result<Vec<RemoteRepoRecord>> {
        let list: UnclonedRepoList = self.request(method::REPOS_LIST_UNCLONED, &Empty {})?;
        Ok(list.repos)
    }

    pub fn add_repo(&mut self, path: &Path) -> Result<RepoRecord> {
        self.request(method::REPOS_ADD, &path_params(path))
    }

    pub fn remove_repo(&mut self, path: &Path) -> Result<()> {
        self.run(method::REPOS_REMOVE, &path_params(path))
    }

    pub fn convert_repo(
        &mut self,
        path: &Path,
        to: ConvertTarget,
        dry_run: bool,
    ) -> Result<ConvertResult> {
        let params = ConvertParams {
            path: path.to_path_buf(),
            to,
            dry_run,
        };
        self.request(method::REPOS_CONVERT, &params)
    }

    /// Catalog path of `repo`, or the planned clone path when it is not cloned.
    pub fn resolve_repo(&mut self, repo: impl Into<RepoParams>) -> Result<String> {
        let resolved: ResolvedRepo = self.request(method::REPOS_RESOLVE, &repo.into())?;
        Ok(resolved.path)
    }

    pub fn clone_repo(&mut self, repo: &str) -> Result<CloneOutcome> {
        self.request(method::REPOS_CLONE, &RepoParams::from(repo))
    }

    /// Start the editor with the result, then call [`Self::mark_opened`].
    pub fn prepare_open(&mut self, repo: impl Into<RepoParams>) -> Result<OpenTarget> {
        self.request(method::REPOS_PREPARE_OPEN, &repo.into())
    }

    /// `path` is [`OpenTarget::path`].
    pub fn mark_opened(&mut self, path: &Path) -> Result<()> {
        self.run(method::REPOS_MARK_OPENED, &path_params(path))
    }

    pub fn set_pinned(&mut self, repo: impl Into<RepoParams>, pinned: bool) -> Result<()> {
        let RepoParams { repo, path } = repo.into();
        let params = SetPinnedParams { repo, path, pinned };
        self.run(method::REPOS_SET_PINNED, &params)
    }

    /// `None` clears the alias.
    pub fn set_alias(&mut self, repo: impl Into<RepoParams>, alias: Option<&str>) -> Result<()> {
        let RepoParams { repo, path } = repo.into();
        let alias = alias.into();
        let params = SetAliasParams { repo, path, alias };
        self.run(method::REPOS_SET_ALIAS, &params)
    }

    /// `None` clears the notes.
    pub fn set_notes(&mut self, repo: impl Into<RepoParams>, notes: Option<&str>) -> Result<()> {
        let RepoParams { repo, path } = repo.into();
        let notes = notes.into();
        let params = SetNotesParams { repo, path, notes };
        self.run(method::REPOS_SET_NOTES, &params)
    }

    /// `None` stands for the branch that is checked out.
    pub fn pull(
        &mut self,
        repo: impl Into<RepoParams>,
        branch: Option<&str>,
    ) -> Result<SyncedBranch> {
        self.request(method::REPOS_PULL, &sync_branch_params(repo.into(), branch))
    }

    /// `None` stands for the branch that is checked out.
    pub fn push(
        &mut self,
        repo: impl Into<RepoParams>,
        branch: Option<&str>,
    ) -> Result<SyncedBranch> {
        self.request(method::REPOS_PUSH, &sync_branch_params(repo.into(), branch))
    }

    /// With the hidden ones.
    pub fn list_branches(&mut self, repo: impl Into<RepoParams>) -> Result<Vec<BranchListItem>> {
        let list: BranchList = self.request(method::BRANCHES_LIST, &repo.into())?;
        Ok(list.branches)
    }

    pub fn set_branch_hidden(
        &mut self,
        repo: impl Into<RepoParams>,
        branch: &str,
        hidden: bool,
    ) -> Result<()> {
        let RepoParams { repo, path } = repo.into();
        let branch = branch.to_string();
        let params = HideBranchParams {
            repo,
            path,
            branch,
            hidden,
        };
        self.run(method::BRANCHES_SET_HIDDEN, &params)
    }

    /// Returns the worktree that was switched.
    pub fn switch_branch(&mut self, repo: impl Into<RepoParams>, branch: &str) -> Result<PathBuf> {
        let RepoParams { repo, path } = repo.into();
        let branch = branch.to_string();
        let switched: SwitchedWorktree = self.request(
            method::BRANCHES_SWITCH,
            &BranchParams { repo, path, branch },
        )?;
        Ok(switched.folder)
    }

    pub fn sync_full(&mut self) -> Result<FullSyncSummary> {
        self.request(method::SYNC_FULL, &SyncParams::default())
    }

    /// Also deletes the local clones whose repo is gone from its host. Without
    /// [`RemoteSyncSummary::prune_local`] in the result, the service is older than this option and
    /// has ignored it.
    pub fn sync_full_and_prune(&mut self) -> Result<FullSyncSummary> {
        self.request(method::SYNC_FULL, &SyncParams { prune_local: true })
    }

    pub fn sync_local(&mut self) -> Result<LocalCatalogSyncSummary> {
        self.request(method::SYNC_LOCAL, &Empty {})
    }

    pub fn sync_remote(&mut self) -> Result<RemoteSyncSummary> {
        self.request(method::SYNC_REMOTE, &SyncParams::default())
    }

    /// See [`Self::sync_full_and_prune`].
    pub fn sync_remote_and_prune(&mut self) -> Result<RemoteSyncSummary> {
        self.request(method::SYNC_REMOTE, &SyncParams { prune_local: true })
    }

    /// What the hosts have told last. Asks none of them.
    pub fn list_merge_requests(&mut self) -> Result<MergeRequestList> {
        self.request(method::MRS_LIST, &Empty {})
    }

    /// Asks the hosts first.
    pub fn refresh_merge_requests(&mut self) -> Result<MergeRequestList> {
        self.request(method::MRS_REFRESH, &Empty {})
    }

    pub fn list_remotes(&mut self) -> Result<Vec<RemoteSourceStatus>> {
        let list: RemoteSourceList = self.request(method::REMOTES_LIST, &Empty {})?;
        Ok(list.remotes)
    }

    pub fn add_remote(&mut self, source: &RemoteSource) -> Result<()> {
        self.run(method::REMOTES_ADD, source)
    }

    pub fn set_remote(&mut self, name: &str, changes: RemotePatch) -> Result<()> {
        let params = SetRemoteParams {
            name: name.to_string(),
            changes,
        };
        self.run(method::REMOTES_SET, &params)
    }

    pub fn remove_remote(&mut self, name: &str) -> Result<()> {
        let params = RemoteNameParams {
            name: name.to_string(),
        };
        self.run(method::REMOTES_REMOVE, &params)
    }

    pub fn list_excludes(&mut self) -> Result<Vec<String>> {
        let list: ExcludeList = self.request(method::EXCLUDES_LIST, &Empty {})?;
        Ok(list.excludes)
    }

    pub fn remove_exclude(&mut self, glob: &str) -> Result<()> {
        let params = ExcludeParams {
            glob: glob.to_string(),
        };
        self.run(method::EXCLUDES_REMOVE, &params)
    }

    pub fn list_roots(&mut self) -> Result<Vec<PathBuf>> {
        let list: RootList = self.request(method::ROOTS_LIST, &Empty {})?;
        Ok(list.roots)
    }

    pub fn add_root(&mut self, path: &Path) -> Result<LocalCatalogSyncSummary> {
        self.request(method::ROOTS_ADD, &path_params(path))
    }

    pub fn remove_root(&mut self, path: &Path, skip_prune: bool) -> Result<()> {
        let params = RemoveRootParams {
            path: path.to_path_buf(),
            skip_prune,
        };
        self.run(method::ROOTS_REMOVE, &params)
    }

    pub fn list_tags(&mut self, repo: impl Into<RepoParams>) -> Result<Vec<String>> {
        let list: TagList = self.request(method::TAGS_LIST, &repo.into())?;
        Ok(list.tags)
    }

    pub fn add_tag(&mut self, repo: impl Into<RepoParams>, tag: &str) -> Result<()> {
        self.run(method::TAGS_ADD, &tag_params(repo.into(), tag))
    }

    pub fn remove_tag(&mut self, repo: impl Into<RepoParams>, tag: &str) -> Result<()> {
        self.run(method::TAGS_REMOVE, &tag_params(repo.into(), tag))
    }

    pub fn reset_database(&mut self) -> Result<DatabaseReset> {
        self.request(method::DB_RESET, &Empty {})
    }

    fn run(&mut self, method: &str, params: &impl serde::Serialize) -> Result<()> {
        self.request(method, params).map(|_: Empty| ())
    }
}
