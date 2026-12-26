mod arguments;
mod autostart;
mod client;
mod errors;
mod git_display;
mod list_display;
mod mr_display;
mod status;
mod status_display;

use anyhow::Context;
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use workpot_core::domain::config::{ClonePolicy, GitProtocol, RemoteProvider, RemoteSource};
use workpot_core::infra::paths;
use workpot_core::services::launch::start_editor;
use workpot_core::services::local_catalog_sync::LocalCatalogSyncSummary;
use workpot_core::services::remote_catalog::{RemoteRepoRecord, RemoteSourceStatus};
use workpot_core::services::remote_catalog_sync::RemoteSyncSummary;
use workpot_core::services::remotes::RemotePatch;
use workpot_core::services::repo_convert::{ConvertResult, ConvertTarget};
use workpot_core::services::repo_fuzzy::fuzzy_match;
use workpot_core::services::repo_priority::section_sort;
use workpot_core::services::sync::FullSyncSummary;
use workpot_core::{
    RepoRecord, SyncedBranch, WorkpotError, annotate_config_comments, init_config_file,
};
use workpot_service::protocol::{MergeRequest, error_code};
use workpot_service::report::{merge_requests_json, merge_requests_of, repos_json};
use workpot_service::{
    Client, ClientError, ServiceError, StopOutcome, WhenLocked, reset_database, serve, stop,
};

use arguments::{PathArg, repo_argument};
use autostart::SERVICE_FAILED;
use client::connect;
use errors::{
    LaunchFailed, explain, hint, map_clone_error, map_convert_error, map_git_error,
    map_input_error, map_open_error, map_pin_error, map_remote_error, map_roots_error,
    map_tag_error, older_build,
};
use git_display::{format_branch, format_git_state};

#[derive(Parser)]
#[command(
    name = "workpot",
    about = "Local git repo workspace launcher",
    long_about = "Local git repo workspace launcher.\n\nPrimary workflow: `list` / `search` to find repos, `open` to launch in Cursor.",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Print resolved config and database paths (creates defaults on first run).
    Paths,
    /// Sync catalog from remote sources and watch roots.
    ///
    /// `workpot sync` runs the full orchestrator (remotes, then local). `workpot sync local` syncs
    /// the local catalog only; `workpot sync remote` indexes remote sources only.
    /// To scan a single new root immediately, use `workpot roots add` instead.
    #[command(args_conflicts_with_subcommands = true)]
    Sync {
        #[command(flatten)]
        prune: PruneArgs,
        #[command(subcommand)]
        command: Option<SyncCommands>,
    },
    /// List repositories in priority order (Pinned > Dirty > Recent > Rest).
    List {
        #[command(flatten)]
        output: OutputArgs,
    },
    /// List your open merge requests (GitLab) and pull requests (GitHub), those that need you first.
    ///
    /// Shows what the hosts have told last. The service polls every host of your repos where `glab`
    /// or `gh` is logged in. A host that cannot be reached is no error: its merge requests are shown
    /// with their age. Columns: status, reference, repo, checkout, time since the last change, title.
    Mrs {
        #[command(flatten)]
        output: OutputArgs,
        /// Poll all hosts first, except those that limit the number of requests.
        #[arg(long)]
        refresh: bool,
    },
    /// Show whether the service runs, its last and running sync, and what needs attention.
    ///
    /// Reports what is stored: it starts no service and looks at no repository. Exits with 0 when
    /// the service has told its status and when none runs, and with 3 when there is a service
    /// that does not tell it.
    Status {
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Register, remove, convert, or inspect repositories in the catalog.
    #[command(subcommand)]
    Repo(RepoCommands),
    /// Add, list, or remove filesystem watch roots for automatic discovery.
    #[command(subcommand)]
    Roots(RootsCommands),
    /// Index GitHub orgs / GitLab groups into the catalog (uses the `gh` / `glab` CLIs).
    #[command(subcommand)]
    Remotes(RemotesCommands),
    /// Clone an indexed remote repo (works under every clone policy).
    ///
    /// Accepts the planned clone path, `source:full/path`, the full remote path, or a unique repo name.
    Clone {
        /// Remote repo identifier.
        repo: String,
    },
    /// List or remove path-exclusion globs applied during local catalog sync scans.
    #[command(subcommand)]
    Excludes(ExcludesCommands),
    /// Add, remove, or list tags on a repository.
    #[command(subcommand)]
    Tag(TagAction),
    /// Pin a repository to the top of the list.
    Pin {
        /// Repository path, alias or name
        repo: String,
    },
    /// Undo `workpot pin`.
    Unpin {
        /// Repository path, alias or name
        repo: String,
    },
    /// Give a repository another display name, or clear it.
    Alias {
        /// Repository path, alias or name
        repo: String,
        /// New alias (max 64 chars). Leave it out to clear the alias.
        #[arg(allow_hyphen_values = true)]
        name: Option<String>,
    },
    /// Write a note on a repository, or clear it.
    Note {
        /// Repository path, alias or name
        repo: String,
        /// New note (max 500 chars), which replaces the old one. Leave it out to clear the note.
        #[arg(allow_hyphen_values = true)]
        text: Option<String>,
    },
    /// List, hide or switch the branches of a repository.
    #[command(subcommand)]
    Branch(BranchCommands),
    /// Pull a branch with `pull_cmd` from config.toml.
    ///
    /// Runs in the Workpot service, without a terminal: git fails instead of asking for a
    /// password. A bare repository is pulled in one of its worktrees.
    Pull {
        /// Repository path, alias or name
        repo: String,
        /// Branch to pull; must be checked out in the repository or one of its worktrees
        /// (default: the current branch).
        #[arg(long)]
        branch: Option<String>,
    },
    /// Push a branch with `push_cmd` from config.toml, by default without any option to force.
    ///
    /// Runs in the Workpot service, without a terminal: git and its hooks fail instead of asking.
    /// Creates the branch on the remote when it is not there yet.
    Push {
        /// Repository path, alias or name
        repo: String,
        /// Local branch to push (default: the current branch).
        #[arg(long)]
        branch: Option<String>,
    },
    /// Fuzzy-filter repositories by query and print in priority order (Pinned > Dirty > Recent > Rest).
    ///
    /// Uses the same fuzzy match algorithm and row format as `workpot list`.
    /// Empty query prints the full list (identical to `workpot list`).
    ///
    /// Note: `#tag` syntax is NOT parsed; the `#` character is treated as plain text in the query.
    /// Use `workpot tag list <repo>` for tag inspection.
    ///
    /// Exits 0 regardless of match count; no matches → silent empty stdout (grep-friendly).
    Search {
        /// Fuzzy query to filter repositories (empty → all repos).
        query: String,
        #[command(flatten)]
        output: OutputArgs,
    },
    /// Open a repository in the configured IDE (default: Cursor).
    ///
    /// Accepts repo name, alias, path key, or canonical path. Ambiguous names
    /// error with numbered matches. Exits 1 if not found, 2 if launch fails.
    Open {
        /// Repository name, alias, path key, or canonical path.
        repo: String,
    },
    /// Initialize or annotate the configuration file.
    Settings {
        #[command(flatten)]
        args: SettingsArgs,
    },
    /// Delete or inspect local SQLite database files.
    #[command(subcommand)]
    Db(DbCommands),
    /// Run the Workpot service in the foreground (one per catalog).
    ///
    /// Listens on `workpot.sock` beside the database, or on `$WORKPOT_SOCKET`. When another
    /// service runs already, waits and takes over once that one ends.
    Serve(ServeArgs),
}

#[derive(clap::Args)]
struct OutputArgs {
    /// Print JSON, as docs/json-output.md describes it.
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
struct ServeArgs {
    /// Exit successfully instead of waiting when another service runs already.
    #[arg(long, conflicts_with = "stop")]
    autostart: bool,
    /// Stop the running service and wait until it has ended.
    #[arg(long)]
    stop: bool,
}

#[derive(Subcommand)]
enum DbCommands {
    /// Delete the local SQLite database and WAL/SHM sidecars.
    ///
    /// Idempotent: succeeds if the database is already absent.
    /// A running service deletes it itself and goes on with an empty catalog.
    Reset,
}

#[derive(Parser)]
struct SettingsArgs {
    #[command(subcommand)]
    command: Option<SettingsCommands>,
    /// Add missing documentation comments to each setting in config.toml.
    #[arg(long)]
    add_comments: bool,
}

#[derive(clap::Args)]
struct PruneArgs {
    /// Delete local clones whose repo was deleted on its host, in this run only.
    ///
    /// Deletes only clones under the `clone_root` of their remote source that are clean and fully
    /// pushed, and only when the host answers that the repo does not exist, which it also does for
    /// a repo that your account may not see. Files that git ignores are deleted with them. Lists
    /// every clone that it deletes or keeps.
    #[arg(long)]
    prune_local: bool,
}

#[derive(Subcommand)]
enum SyncCommands {
    /// Sync local catalog only (watch-root rescan + git refresh).
    Local,
    /// Index remote sources only (list, and auto-clone per source policy).
    Remote {
        #[command(flatten)]
        prune: PruneArgs,
    },
}

#[derive(Subcommand)]
enum RemotesCommands {
    /// Add a remote source: every repo under a GitHub org/user or GitLab group (subgroups included).
    Add(RemoteAddArgs),
    /// List configured remote sources with index status.
    List,
    /// Remove a source and its index (local clones stay as ordinary repos).
    Remove {
        /// Source name.
        name: String,
    },
    /// Change settings of a source.
    Set(RemoteSetArgs),
}

#[derive(clap::Args)]
struct RemoteAddArgs {
    /// GitHub org/user, or GitLab group path (e.g. `acme/platform`).
    path: String,
    /// Hosting provider.
    #[arg(long, value_enum)]
    provider: CliProvider,
    /// Directory clones are placed under (`~` allowed).
    #[arg(long)]
    clone_root: PathBuf,
    /// Source label (default: last segment of PATH).
    #[arg(long)]
    name: Option<String>,
    /// Host for GitHub Enterprise / self-hosted GitLab (default: provider's public host).
    #[arg(long)]
    host: Option<String>,
    /// What happens automatically to repos that are not cloned.
    #[arg(long, value_enum, default_value = "manual")]
    policy: CliClonePolicy,
    /// Hide archived repos.
    #[arg(long)]
    exclude_archived: bool,
    /// Override the CLI's configured `git_protocol` for this source.
    #[arg(long, value_enum)]
    protocol: Option<CliProtocol>,
    /// Do not index right after adding.
    #[arg(long)]
    no_sync: bool,
}

#[derive(clap::Args)]
struct RemoteSetArgs {
    /// Source name.
    name: String,
    #[arg(long, value_enum)]
    policy: Option<CliClonePolicy>,
    #[arg(long)]
    include_archived: Option<bool>,
    #[arg(long)]
    clone_root: Option<PathBuf>,
    /// `ssh`, `https`, or `default` to follow the CLI's `git_protocol`.
    #[arg(long)]
    protocol: Option<String>,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum CliProvider {
    Github,
    Gitlab,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum CliClonePolicy {
    Manual,
    OnOpen,
    Auto,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum CliProtocol {
    Ssh,
    Https,
}

impl From<CliProvider> for RemoteProvider {
    fn from(p: CliProvider) -> Self {
        match p {
            CliProvider::Github => Self::Github,
            CliProvider::Gitlab => Self::Gitlab,
        }
    }
}

impl From<CliClonePolicy> for ClonePolicy {
    fn from(p: CliClonePolicy) -> Self {
        match p {
            CliClonePolicy::Manual => Self::Manual,
            CliClonePolicy::OnOpen => Self::OnOpen,
            CliClonePolicy::Auto => Self::Auto,
        }
    }
}

impl From<CliProtocol> for GitProtocol {
    fn from(p: CliProtocol) -> Self {
        match p {
            CliProtocol::Ssh => Self::Ssh,
            CliProtocol::Https => Self::Https,
        }
    }
}

#[derive(Subcommand)]
enum SettingsCommands {
    /// Write a documented default config.toml.
    Init {
        /// Overwrite existing config.toml.
        #[arg(long)]
        force: bool,
    },
}

#[derive(Clone, Debug, clap::ValueEnum)]
enum CliConvertTarget {
    Bare,
    Local,
}

#[derive(Subcommand)]
enum RepoCommands {
    /// Register a git worktree or bare repository path.
    ///
    /// Manual registration bypasses scan exclude globs.
    Add { path: PathBuf },
    /// Flat catalog dump with git-state columns (admin/debug).
    ///
    /// Unlike `workpot list`, does not apply its priority order or icons.
    List,
    /// Remove a registered repository.
    Remove { path: PathBuf },
    /// Migrate a repository between local checkout and bare+worktree layouts.
    Convert {
        /// Absolute or relative path to the repository to convert.
        path: PathBuf,
        /// Target layout: bare or local.
        #[arg(long)]
        to: CliConvertTarget,
        /// Print resolved target paths and preflight gate results without making any changes.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum ExcludesCommands {
    /// List configured exclude globs.
    ///
    /// Globs are also added automatically by `workpot repo remove`.
    List,
    /// Remove an exclude glob from config.
    ///
    /// Re-index may re-discover repos under matching paths unless the watch root is also removed.
    Remove { glob: String },
}

#[derive(Subcommand)]
enum TagAction {
    /// Add a tag to a repository.
    Add {
        /// Repository path or name
        repo: String,
        /// Tag to add (max 64 chars, no #)
        tag: String,
    },
    /// Remove a tag from a repository.
    Remove {
        /// Repository path or name
        repo: String,
        /// Tag to remove
        tag: String,
    },
    /// List tags for a repository.
    List {
        /// Repository path or name
        repo: String,
    },
}

#[derive(Subcommand)]
enum BranchCommands {
    /// List branches: local only, then with a remote, then remote only; newest first.
    List {
        /// Repository path, alias or name
        repo: String,
        /// Include hidden branches.
        #[arg(long)]
        all: bool,
    },
    /// Leave a branch out of the lists.
    Hide {
        /// Repository path, alias or name
        repo: String,
        branch: String,
    },
    /// Undo `workpot branch hide`.
    Unhide {
        /// Repository path, alias or name
        repo: String,
        branch: String,
    },
    /// Check out a branch.
    ///
    /// Creates a branch that only exists on `origin` as a local one. Refuses to switch when that
    /// could lose work: uncommitted changes to tracked files, an unfinished merge or rebase,
    /// commits that are on no branch, or files in the way that git does not track.
    Switch {
        /// Repository path, alias or name
        repo: String,
        branch: String,
    },
}

#[derive(Subcommand)]
enum RootsCommands {
    /// Add a watch root and scan it immediately.
    Add { path: PathBuf },
    /// List configured watch roots.
    List,
    /// Remove a watch root and prune cataloged repos under it by default.
    Remove {
        path: PathBuf,
        /// Keep cataloged repos under this root (orphan scan rows until `workpot sync` or `repo remove`).
        #[arg(long)]
        skip_prune: bool,
    },
}

/// `workpot serve` has no other output, so what the service does shows by default.
const LOG_FILTER: &str = "warn,workpot_service=info";

fn main() -> ExitCode {
    // Fails only when a logger is already installed; the logger itself is not usable to say so.
    if let Err(e) =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(LOG_FILTER))
            .try_init()
    {
        eprintln!("warning: logger not initialised: {e}");
    }
    match run() {
        Ok(code) => code,
        Err(e) => {
            // In one piece, because services share their log.
            let mut message = format!("{e:#}\n");
            if let Some(hint) = hint(&e) {
                message.push_str(&format!("hint: {hint}\n"));
            }
            eprint!("{message}");
            if e.is::<LaunchFailed>() {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn print_ordered_repos(
    client: &mut Client,
    repos: Vec<RepoRecord>,
    merge_requests: &[MergeRequest],
) -> anyhow::Result<()> {
    let config = client.config()?;
    let ordered = list_display::ordered_with_icons(repos, &config, unix_now_secs());
    for (repo, icon) in &ordered {
        let row = list_display::format_list_row(repo, icon);
        let of_repo: Vec<String> = merge_requests_of(merge_requests, &repo.path)
            .map(|(merge_request, _)| mr_display::format_reference(merge_request))
            .collect();
        println!("{}", list_display::with_merge_requests(row, &of_repo));
    }
    Ok(())
}

fn run_mrs(json: bool, refresh: bool) -> anyhow::Result<()> {
    let mut client = connect()?;
    let list = if refresh {
        client.refresh_merge_requests()
    } else {
        client.list_merge_requests()
    };
    let list = list.map_err(|e| match e {
        ClientError::Service(refused) if refused.code == error_code::UNKNOWN_METHOD => {
            anyhow::anyhow!("cannot list merge requests: {}", older_build())
        }
        other => anyhow::Error::from(other).context("cannot list merge requests"),
    })?;
    if json {
        println!("{}", merge_requests_json(&list)?);
    } else {
        let text = mr_display::format_merge_requests(&list, unix_now_secs(), terminal_width());
        print!("{text}");
    }
    Ok(())
}

/// `None` when stdout is no terminal.
fn terminal_width() -> Option<usize> {
    let size = rustix::termios::tcgetwinsize(std::io::stdout()).ok()?;
    (size.ws_col > 0).then(|| usize::from(size.ws_col))
}

/// `None` for a service that runs since before an upgrade and does not know them.
fn known_merge_requests(client: &mut Client) -> anyhow::Result<Option<Vec<MergeRequest>>> {
    match client.list_merge_requests() {
        Ok(list) => Ok(Some(list.merge_requests)),
        Err(ClientError::Service(e)) if e.code == error_code::UNKNOWN_METHOD => Ok(None),
        Err(e) => Err(e).context("cannot list merge requests"),
    }
}

fn run() -> anyhow::Result<ExitCode> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Paths => run_paths(),
        Commands::Sync { prune, command } => run_sync_cmd(command, prune.prune_local),
        Commands::List { output } => run_search("", output.json),
        Commands::Mrs { output, refresh } => run_mrs(output.json, refresh),
        Commands::Status { output } => return status::run(output.json),
        Commands::Repo(sub) => run_repo(sub),
        Commands::Excludes(sub) => run_excludes(sub),
        Commands::Roots(sub) => run_roots(sub),
        Commands::Remotes(sub) => run_remotes(sub),
        Commands::Clone { repo } => run_clone(&repo),
        Commands::Tag(action) => run_tag(action),
        Commands::Pin { repo } => run_pin(&repo, true),
        Commands::Unpin { repo } => run_pin(&repo, false),
        Commands::Alias { repo, name } => connect()?
            .set_alias(repo_argument(&repo), name.as_deref())
            .map_err(map_input_error),
        Commands::Note { repo, text } => connect()?
            .set_notes(repo_argument(&repo), text.as_deref())
            .map_err(map_input_error),
        Commands::Branch(sub) => run_branch(sub),
        Commands::Pull { repo, branch } => run_pull(&repo, branch.as_deref()),
        Commands::Push { repo, branch } => run_push(&repo, branch.as_deref()),
        Commands::Search { query, output } => run_search(&query, output.json),
        Commands::Open { repo } => run_open(&repo),
        Commands::Settings { args } => run_settings(args),
        Commands::Db(sub) => run_db(sub),
        Commands::Serve(args) => run_serve(&args),
    }?;
    Ok(ExitCode::SUCCESS)
}

fn run_serve(args: &ServeArgs) -> anyhow::Result<()> {
    if args.stop {
        return stop_service();
    }
    let when_locked = if args.autostart {
        WhenLocked::Return
    } else {
        WhenLocked::Wait
    };
    serve(when_locked).context(SERVICE_FAILED)
}

/// Idempotent, like `workpot db reset`: a service that does not run is already stopped.
fn stop_service() -> anyhow::Result<()> {
    match stop().context("failed to stop the service")? {
        StopOutcome::Stopped => println!("service stopped"),
        StopOutcome::WasNotRunning => println!("service is not running"),
    }
    Ok(())
}

fn run_db(sub: DbCommands) -> anyhow::Result<()> {
    match sub {
        DbCommands::Reset => run_db_reset(),
    }
}

fn run_db_reset() -> anyhow::Result<()> {
    let db_path = paths::database_file().context("failed to resolve database path")?;
    let report = reset_database()
        .map_err(|e| match e {
            ServiceError::Client(e) => explain(e),
            other => other.into(),
        })
        .with_context(|| format!("failed to delete database at {}", db_path.display()))?;
    if report.deleted.is_empty() {
        println!("already absent: {}", report.database.display());
    } else {
        for path in &report.deleted {
            println!("deleted: {}", path.display());
        }
    }
    Ok(())
}

fn run_settings(args: SettingsArgs) -> anyhow::Result<()> {
    if args.add_comments && args.command.is_some() {
        anyhow::bail!("settings: use either a subcommand or --add-comments, not both");
    }
    match args.command {
        Some(SettingsCommands::Init { force }) => run_settings_init(force),
        None if args.add_comments => run_settings_add_comments(),
        None => Err(anyhow::anyhow!(
            "settings requires a subcommand or --add-comments (try `workpot settings init` or `workpot settings --help`)"
        )),
    }
}

fn run_settings_init(force: bool) -> anyhow::Result<()> {
    let config_path = paths::config_file().context("failed to resolve config path")?;
    let home = directories::BaseDirs::new()
        .map(|b| b.home_dir().to_path_buf())
        .ok_or_else(|| anyhow::anyhow!("could not resolve home directory"))?;
    init_config_file(&config_path, &home, force).map_err(|e| match e {
        WorkpotError::Config(msg) => anyhow::anyhow!(msg),
        other => other.into(),
    })?;
    println!("wrote {}", config_path.display());
    Ok(())
}

fn run_settings_add_comments() -> anyhow::Result<()> {
    let config_path = paths::config_file().context("failed to resolve config path")?;
    let added = annotate_config_comments(&config_path)?;
    if added == 0 {
        println!("no missing comments");
    } else {
        println!(
            "added {added} comment block(s) to {}",
            config_path.display()
        );
    }
    Ok(())
}

fn run_paths() -> anyhow::Result<()> {
    let mut client = connect()?;
    let paths = client.paths()?;
    let roots = client.list_roots()?;
    println!("config: {}", paths.config.display());
    println!("database: {}", paths.database.display());
    if roots.is_empty() {
        println!("watch_roots: (none)");
    } else {
        println!("watch_roots: (first-run config may seed ~/code and ~/dev when those dirs exist)");
        for root in roots {
            println!("  {}", root.display());
        }
    }
    Ok(())
}

fn print_remote_summary(summary: &RemoteSyncSummary) {
    if summary.sources == 0 {
        return;
    }
    println!(
        "remote: {} indexed, +{} new, {} gone, {} cloned, {} pruned, {} errors{}",
        summary.indexed,
        summary.added,
        summary.gone,
        summary.cloned,
        summary.pruned,
        summary.errors,
        if summary.skipped_ttl > 0 {
            format!(
                " ({} source(s) skipped: synced recently)",
                summary.skipped_ttl
            )
        } else {
            String::new()
        }
    );
    for err in &summary.source_errors {
        eprintln!("warning: remote {}: {}", err.source, err.message);
    }
}

fn print_warnings(summary: &LocalCatalogSyncSummary) {
    for warning in &summary.warnings {
        eprintln!("warning: {warning}");
    }
}

/// Ask for this at the end: it fails when the service has ignored `--prune-local`.
fn print_pruned(summary: &RemoteSyncSummary) -> anyhow::Result<()> {
    let Some(report) = &summary.prune_local else {
        anyhow::bail!("--prune-local was ignored: {}", errors::older_build());
    };
    if report.is_empty() && summary.errors > 0 {
        println!("found no local clone of a deleted repo, but not everything went well");
    } else {
        println!("{report}");
    }
    Ok(())
}

/// `prune_local` is about the full sync; `sync remote` has a flag of its own.
fn run_sync_cmd(scope: Option<SyncCommands>, prune_local: bool) -> anyhow::Result<()> {
    let mut client = connect()?;
    match scope {
        None if prune_local => {
            let full = client.sync_full_and_prune()?;
            print_full_summary(&full);
            print_pruned(&full.remote)
        }
        None => {
            print_full_summary(&client.sync_full()?);
            Ok(())
        }
        Some(SyncCommands::Local) => {
            print_local_summary("sync local", &client.sync_local()?);
            Ok(())
        }
        Some(SyncCommands::Remote { prune }) if prune.prune_local => {
            let remote = client.sync_remote_and_prune()?;
            print_remote_only_summary(&remote);
            print_pruned(&remote)
        }
        Some(SyncCommands::Remote { .. }) => {
            print_remote_only_summary(&client.sync_remote()?);
            Ok(())
        }
    }
}

fn print_full_summary(summary: &FullSyncSummary) {
    print_remote_summary(&summary.remote);
    print_local_summary("sync", &summary.local);
}

fn print_remote_only_summary(summary: &RemoteSyncSummary) {
    if summary.sources == 0 {
        println!("sync remote: no remote sources configured (see `workpot remotes add`)");
    }
    print_remote_summary(summary);
}

fn print_local_summary(label: &str, summary: &LocalCatalogSyncSummary) {
    println!(
        "{label}: +{} -{} skipped {} / git: {} refreshed, {} errors",
        summary.added, summary.removed, summary.skipped, summary.git_refreshed, summary.git_errors
    );
    print_warnings(summary);
}

fn run_remotes(sub: RemotesCommands) -> anyhow::Result<()> {
    match sub {
        RemotesCommands::Add(args) => run_remotes_add(args),
        RemotesCommands::List => run_remotes_list(),
        RemotesCommands::Remove { name } => run_remotes_remove(&name),
        RemotesCommands::Set(args) => run_remotes_set(args),
    }
}

fn run_remotes_add(args: RemoteAddArgs) -> anyhow::Result<()> {
    let trimmed = args.path.trim().trim_matches('/').to_string();
    let name = args
        .name
        .unwrap_or_else(|| trimmed.rsplit('/').next().unwrap_or(&trimmed).to_string());
    let source = RemoteSource {
        name: name.clone(),
        provider: args.provider.into(),
        host: args.host,
        path: trimmed,
        clone_root: args.clone_root,
        clone_policy: args.policy.into(),
        include_archived: !args.exclude_archived,
        protocol: args.protocol.map(Into::into),
    };
    let mut client = connect()?;
    client.add_remote(&source).map_err(map_remote_error)?;
    println!("added remote source {name}");
    if !args.no_sync {
        let summary = client.sync_remote()?;
        print_remote_summary(&summary);
    }
    Ok(())
}

fn run_remotes_list() -> anyhow::Result<()> {
    let statuses = connect()?.list_remotes()?;
    if statuses.is_empty() {
        println!("no remote sources configured (see `workpot remotes add`)");
    }
    let now = unix_now_secs();
    for status in &statuses {
        println!("{}", format_remote_source_line(status));
        println!("{}", format_last_sync_line(status, now));
    }
    Ok(())
}

fn format_remote_source_line(s: &RemoteSourceStatus) -> String {
    let removed_upstream = if s.gone_count > 0 {
        format!(" removed-upstream={}", s.gone_count)
    } else {
        String::new()
    };
    format!(
        "{} {}:{}/{} -> {} policy={} repos={} cloned={}{}",
        s.name,
        s.provider.as_str(),
        s.host,
        s.path,
        s.clone_root.display(),
        s.clone_policy.as_str(),
        s.repo_count,
        s.cloned_count,
        removed_upstream,
    )
}

fn format_last_sync_line(s: &RemoteSourceStatus, now: i64) -> String {
    match (s.last_run_status.as_deref(), s.last_run_at) {
        (Some(status), Some(at)) => {
            let ago = format_ago(now.saturating_sub(at));
            match s.last_run_message.as_deref() {
                Some(msg) if status == "error" => format!("  last sync: error {ago} ago: {msg}"),
                _ => format!("  last sync: {status} {ago} ago"),
            }
        }
        _ => "  last sync: never (run `workpot sync remote`)".to_string(),
    }
}

fn run_remotes_remove(name: &str) -> anyhow::Result<()> {
    connect()?.remove_remote(name).map_err(map_remote_error)?;
    println!("removed remote source {name}");
    Ok(())
}

/// `None` = leave unchanged, `Some(None)` = follow the CLI's `git_protocol`, `Some(Some(p))` = pin `p`.
fn parse_protocol_override(raw: Option<&str>) -> anyhow::Result<Option<Option<GitProtocol>>> {
    match raw {
        None => Ok(None),
        Some("default") => Ok(Some(None)),
        Some(raw) => GitProtocol::parse(raw)
            .map(|protocol| Some(Some(protocol)))
            .ok_or_else(|| anyhow::anyhow!("invalid protocol {raw:?}: use ssh, https, or default")),
    }
}

fn run_remotes_set(args: RemoteSetArgs) -> anyhow::Result<()> {
    let protocol = parse_protocol_override(args.protocol.as_deref())?;
    connect()?
        .set_remote(
            &args.name,
            RemotePatch {
                clone_policy: args.policy.map(Into::into),
                include_archived: args.include_archived,
                clone_root: args.clone_root,
                protocol,
            },
        )
        .map_err(map_remote_error)?;
    println!("updated remote source {}", args.name);
    Ok(())
}

const SECS_PER_MINUTE: i64 = 60;
const SECS_PER_HOUR: i64 = 60 * SECS_PER_MINUTE;
const SECS_PER_DAY: i64 = 24 * SECS_PER_HOUR;

fn format_ago(secs: i64) -> String {
    match secs {
        s if s < SECS_PER_MINUTE => format!("{s}s"),
        s if s < SECS_PER_HOUR => format!("{}m", s / SECS_PER_MINUTE),
        s if s < SECS_PER_DAY => format!("{}h", s / SECS_PER_HOUR),
        s => format!("{}d", s / SECS_PER_DAY),
    }
}

fn run_clone(identifier: &str) -> anyhow::Result<()> {
    let outcome = connect()?
        .clone_repo(identifier)
        .map_err(|e| map_clone_error(e, identifier))?;
    if outcome.already_cloned {
        println!("already cloned: {}", outcome.local_path.display());
    } else {
        println!("cloned: {}", outcome.local_path.display());
    }
    Ok(())
}

/// Row-compatible stand-in so remote-only repos reuse the local fuzzy matcher and row format.
fn remote_as_repo_record(record: &RemoteRepoRecord) -> RepoRecord {
    RepoRecord {
        path: record.clone_path.clone(),
        name: record.name.clone(),
        registered_at: record.first_seen_at,
        source: "remote".to_string(),
        git_common_dir: String::new(),
        branch: None,
        head_commit: None,
        is_dirty: None,
        ahead: None,
        behind: None,
        git_refreshed_at: None,
        git_state_error: None,
        last_opened_at: None,
        pinned: false,
        pin_order: None,
        notes: None,
        tags: vec![record.full_path.clone()],
        alias: None,
    }
}

fn matching_uncloned(client: &mut Client, query: &str) -> anyhow::Result<Vec<RemoteRepoRecord>> {
    let mut uncloned = client.list_uncloned_repos()?;
    if !query.is_empty() {
        uncloned.retain(|record| fuzzy_match(query, &remote_as_repo_record(record)));
    }
    Ok(uncloned)
}

fn print_uncloned(uncloned: &[RemoteRepoRecord]) {
    for record in uncloned {
        println!(
            "☁️ {} {} (not cloned)",
            list_display::shorten_parent_dir(&record.clone_path),
            record.name
        );
    }
}

/// `workpot list` is a search for everything.
fn run_search(query: &str, json: bool) -> anyhow::Result<()> {
    let mut client = connect()?;
    let mut repos = client.list_repos().context("list failed")?;
    // An empty (or whitespace-only) query keeps every repo; skipping the filter also avoids
    // an allocation on the common no-query path.
    let trimmed = query.trim();
    if !trimmed.is_empty() {
        repos.retain(|r| fuzzy_match(trimmed, r));
    }
    let merge_requests = known_merge_requests(&mut client)?;
    if json {
        let config = client.config()?;
        let uncloned = matching_uncloned(&mut client, trimmed)?;
        let sections = section_sort(&repos, &config, unix_now_secs());
        println!(
            "{}",
            repos_json(&sections, &uncloned, merge_requests.as_deref())?
        );
        return Ok(());
    }
    print_ordered_repos(&mut client, repos, &merge_requests.unwrap_or_default())?;
    print_uncloned(&matching_uncloned(&mut client, trimmed)?);
    Ok(())
}

fn run_repo(sub: RepoCommands) -> anyhow::Result<()> {
    match sub {
        RepoCommands::Add { path } => {
            let path = PathArg::new(path)?;
            let record = connect()?
                .add_repo(path.absolute())
                .map_err(|e| path.as_typed(e))
                .context("repo add failed")?;
            println!("registered: {}", record.path.display());
        }
        RepoCommands::List => run_repo_list()?,
        RepoCommands::Remove { path } => {
            let path = PathArg::new(path)?;
            connect()?
                .remove_repo(path.absolute())
                .map_err(|e| path.as_typed(e))
                .context("repo remove failed")?;
            println!("removed: {}", path.typed().display());
        }
        RepoCommands::Convert { path, to, dry_run } => run_repo_convert(path, to, dry_run)?,
    }
    Ok(())
}

fn run_repo_list() -> anyhow::Result<()> {
    let repos = connect()?.list_repos().context("repo list failed")?;
    for repo in repos {
        let display_name = repo.alias.as_deref().unwrap_or(&repo.name);
        println!(
            "{}  {}  {}",
            display_name,
            repo.path.display(),
            format_git_state(&repo)
        );
    }
    Ok(())
}

fn run_repo_convert(path: PathBuf, to: CliConvertTarget, dry_run: bool) -> anyhow::Result<()> {
    let path = PathArg::new(path)?;
    let core_target = match to {
        CliConvertTarget::Bare => ConvertTarget::Bare,
        CliConvertTarget::Local => ConvertTarget::Local,
    };
    match connect()?
        .convert_repo(path.absolute(), core_target, dry_run)
        .map_err(|e| map_convert_error(path.as_typed(e)))?
    {
        ConvertResult::Converted { from, to } => {
            println!("converted: {} -> {}", from.display(), to.display());
        }
        ConvertResult::DryRun {
            preflight,
            resolved_paths,
        } => {
            for (label, resolved) in resolved_paths {
                println!("  {}: {}", label, resolved.display());
            }
            println!("preflight: {preflight:?}");
        }
    }
    Ok(())
}

fn run_excludes(sub: ExcludesCommands) -> anyhow::Result<()> {
    let mut client = connect()?;
    match sub {
        ExcludesCommands::List => {
            for glob in client.list_excludes()? {
                println!("{glob}");
            }
        }
        ExcludesCommands::Remove { glob } => {
            client
                .remove_exclude(&glob)
                .context("excludes remove failed")?;
            println!("removed exclude: {glob}");
        }
    }
    Ok(())
}

fn run_roots(sub: RootsCommands) -> anyhow::Result<()> {
    match sub {
        RootsCommands::Add { path } => {
            let path = PathArg::new(path)?;
            let summary = connect()?
                .add_root(path.absolute())
                .map_err(|e| map_roots_error(path.as_typed(e)))?;
            println!("watch root added: {}", path.typed().display());
            print_warnings(&summary);
        }
        RootsCommands::List => {
            for root in connect()?.list_roots()? {
                println!("{}", root.display());
            }
        }
        RootsCommands::Remove { path, skip_prune } => {
            let path = PathArg::new(path)?;
            connect()?
                .remove_root(path.absolute(), skip_prune)
                .map_err(|e| map_roots_error(path.as_typed(e)))?;
            println!("watch root removed: {}", path.typed().display());
        }
    }
    Ok(())
}

fn run_tag(action: TagAction) -> anyhow::Result<()> {
    match action {
        TagAction::Add { repo, tag } => connect()?
            .add_tag(repo_argument(&repo), &tag)
            .map_err(map_tag_error)?,
        TagAction::Remove { repo, tag } => connect()?
            .remove_tag(repo_argument(&repo), &tag)
            .map_err(map_tag_error)?,
        TagAction::List { repo } => {
            let tags = connect()?.list_tags(repo_argument(&repo))?;
            if tags.is_empty() {
                println!("(no tags)");
            } else {
                for tag in tags {
                    println!("{tag}");
                }
            }
        }
    }
    Ok(())
}

fn run_pin(repo: &str, pinned: bool) -> anyhow::Result<()> {
    connect()?
        .set_pinned(repo_argument(repo), pinned)
        .map_err(map_pin_error)
}

fn run_branch(sub: BranchCommands) -> anyhow::Result<()> {
    match sub {
        BranchCommands::List { repo, all } => {
            let branches = connect()?.list_branches(repo_argument(&repo))?;
            for branch in branches.iter().filter(|branch| all || !branch.hidden) {
                println!("{}", format_branch(branch));
            }
        }
        BranchCommands::Hide { repo, branch } => connect()?
            .set_branch_hidden(repo_argument(&repo), &branch, true)
            .map_err(map_input_error)?,
        BranchCommands::Unhide { repo, branch } => connect()?
            .set_branch_hidden(repo_argument(&repo), &branch, false)
            .map_err(map_input_error)?,
        BranchCommands::Switch { repo, branch } => {
            let folder = connect()?
                .switch_branch(repo_argument(&repo), &branch)
                .map_err(map_input_error)?;
            println!("on branch {}: {}", branch.trim(), folder.display());
        }
    }
    Ok(())
}

fn run_pull(repo: &str, branch: Option<&str>) -> anyhow::Result<()> {
    let pulled = connect()?
        .pull(repo_argument(repo), branch)
        .map_err(|e| map_git_error(e, "pull"))?;
    print_synced("pulled", &pulled);
    Ok(())
}

fn run_push(repo: &str, branch: Option<&str>) -> anyhow::Result<()> {
    let pushed = connect()?
        .push(repo_argument(repo), branch)
        .map_err(|e| map_git_error(e, "push"))?;
    print_synced("pushed", &pushed);
    Ok(())
}

fn print_synced(done: &str, synced: &SyncedBranch) {
    if !synced.output.is_empty() {
        println!("{}", synced.output);
    }
    println!("{done} {}: {}", synced.branch, synced.folder.display());
}

/// The editor belongs to the user's terminal, so this process starts it and not the service.
fn run_open(identifier: &str) -> anyhow::Result<()> {
    let mut client = connect()?;
    // Ambiguous and not-found identifiers come back as errors.
    let path_key = client.resolve_repo(repo_argument(identifier))?;
    // Print the full canonical path before launch.
    println!("opening: {path_key}");
    let target = client
        .prepare_open(path_key.as_str())
        .map_err(map_open_error)?;
    start_editor(&target).map_err(LaunchFailed)?;
    client.mark_opened(&target.path).map_err(map_open_error)
}

#[cfg(test)]
mod cli_parse_tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_top_level_subcommands() {
        assert!(matches!(
            Cli::try_parse_from(["workpot", "paths"]).unwrap().command,
            Commands::Paths
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "sync"]).unwrap().command,
            Commands::Sync { command: None, .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "sync", "local"])
                .unwrap()
                .command,
            Commands::Sync {
                command: Some(SyncCommands::Local),
                ..
            }
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "list"]).unwrap().command,
            Commands::List { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "search", "foo"])
                .unwrap()
                .command,
            Commands::Search { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "open", "myrepo"])
                .unwrap()
                .command,
            Commands::Open { .. }
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "db", "reset"])
                .unwrap()
                .command,
            Commands::Db(DbCommands::Reset)
        ));
    }

    #[test]
    fn parses_repo_roots_and_tag_subcommands() {
        assert!(matches!(
            Cli::try_parse_from(["workpot", "repo", "add", "/tmp/r"])
                .unwrap()
                .command,
            Commands::Repo(RepoCommands::Add { .. })
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "repo", "remove", "/tmp/r"])
                .unwrap()
                .command,
            Commands::Repo(RepoCommands::Remove { .. })
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "roots", "remove", "/tmp/root", "--skip-prune"])
                .unwrap()
                .command,
            Commands::Roots(RootsCommands::Remove {
                skip_prune: true,
                ..
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "tag", "add", "repo", "work"])
                .unwrap()
                .command,
            Commands::Tag(TagAction::Add { .. })
        ));
        assert!(matches!(
            Cli::try_parse_from(["workpot", "tag", "list", "repo"])
                .unwrap()
                .command,
            Commands::Tag(TagAction::List { .. })
        ));
    }

    #[test]
    fn parses_repo_convert_bare() {
        assert!(matches!(
            Cli::try_parse_from(["workpot", "repo", "convert", "/tmp/r", "--to", "bare"])
                .unwrap()
                .command,
            Commands::Repo(RepoCommands::Convert { dry_run: false, .. })
        ));
    }

    #[test]
    fn parses_repo_convert_dry_run() {
        assert!(matches!(
            Cli::try_parse_from([
                "workpot",
                "repo",
                "convert",
                "/tmp/r",
                "--to",
                "local",
                "--dry-run"
            ])
            .unwrap()
            .command,
            Commands::Repo(RepoCommands::Convert { dry_run: true, .. })
        ));
    }

    #[test]
    fn parses_settings_init() {
        assert!(matches!(
            Cli::try_parse_from(["workpot", "settings", "init"])
                .unwrap()
                .command,
            Commands::Settings {
                args: SettingsArgs {
                    command: Some(SettingsCommands::Init { force: false }),
                    add_comments: false,
                },
            }
        ));
    }

    #[test]
    fn parses_settings_init_force() {
        assert!(matches!(
            Cli::try_parse_from(["workpot", "settings", "init", "--force"])
                .unwrap()
                .command,
            Commands::Settings {
                args: SettingsArgs {
                    command: Some(SettingsCommands::Init { force: true }),
                    add_comments: false,
                },
            }
        ));
    }

    #[test]
    fn parses_settings_add_comments() {
        assert!(matches!(
            Cli::try_parse_from(["workpot", "settings", "--add-comments"])
                .unwrap()
                .command,
            Commands::Settings {
                args: SettingsArgs {
                    command: None,
                    add_comments: true,
                },
            }
        ));
    }
}

#[cfg(test)]
mod remote_format_tests {
    use super::*;

    fn status(gone_count: u32) -> RemoteSourceStatus {
        RemoteSourceStatus {
            name: "platform".to_string(),
            provider: RemoteProvider::Gitlab,
            host: "git.example.com".to_string(),
            path: "acme/platform".to_string(),
            clone_root: PathBuf::from("/tmp/clones"),
            clone_policy: ClonePolicy::Manual,
            repo_count: 3,
            cloned_count: 1,
            gone_count,
            last_run_status: None,
            last_run_at: None,
            last_run_message: None,
        }
    }

    #[test]
    fn parse_protocol_override_distinguishes_unchanged_default_and_pinned() {
        assert_eq!(parse_protocol_override(None).unwrap(), None);
        assert_eq!(
            parse_protocol_override(Some("default")).unwrap(),
            Some(None)
        );
        assert_eq!(
            parse_protocol_override(Some("ssh")).unwrap(),
            Some(Some(GitProtocol::Ssh))
        );
        assert_eq!(
            parse_protocol_override(Some("https")).unwrap(),
            Some(Some(GitProtocol::Https))
        );
        let err = parse_protocol_override(Some("bogus")).unwrap_err();
        assert_eq!(
            err.to_string(),
            "invalid protocol \"bogus\": use ssh, https, or default"
        );
    }

    #[test]
    fn source_line_omits_removed_upstream_when_none_gone() {
        assert_eq!(
            format_remote_source_line(&status(0)),
            "platform gitlab:git.example.com/acme/platform -> /tmp/clones \
             policy=manual repos=3 cloned=1"
        );
    }

    #[test]
    fn source_line_appends_removed_upstream_count() {
        let s = status(2);
        assert_eq!(
            format_remote_source_line(&s),
            "platform gitlab:git.example.com/acme/platform -> /tmp/clones \
             policy=manual repos=3 cloned=1 removed-upstream=2"
        );
    }

    #[test]
    fn last_sync_line_covers_never_ok_and_error() {
        let now = 10_000;
        assert_eq!(
            format_last_sync_line(&status(0), now),
            "  last sync: never (run `workpot sync remote`)"
        );

        let mut ok = status(0);
        ok.last_run_status = Some("ok".to_string());
        ok.last_run_at = Some(now - 120);
        assert_eq!(format_last_sync_line(&ok, now), "  last sync: ok 2m ago");
        // A message on a non-error run is not shown.
        ok.last_run_message = Some("ignored".to_string());
        assert_eq!(format_last_sync_line(&ok, now), "  last sync: ok 2m ago");

        let mut err = status(0);
        err.last_run_status = Some("error".to_string());
        err.last_run_at = Some(now - 30);
        err.last_run_message = Some("glab failed".to_string());
        assert_eq!(
            format_last_sync_line(&err, now),
            "  last sync: error 30s ago: glab failed"
        );
        // Error without a message falls back to the plain form.
        err.last_run_message = None;
        assert_eq!(
            format_last_sync_line(&err, now),
            "  last sync: error 30s ago"
        );
    }

    #[test]
    fn format_ago_switches_unit_at_each_boundary() {
        for (secs, expected) in [
            (0, "0s"),
            (59, "59s"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h"),
            (86_399, "23h"),
            (86_400, "1d"),
            (172_800, "2d"),
        ] {
            assert_eq!(format_ago(secs), expected, "secs={secs}");
        }
    }
}
