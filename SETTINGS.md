# Workpot settings reference

All settings live in `config.toml`. The service creates the file with defaults when it starts and there is none.

| File     | macOS                                              | Linux                               |
| -------- | -------------------------------------------------- | ----------------------------------- |
| Settings | `~/.config/workpot/config.toml`                    | `~/.config/workpot/config.toml`     |
| Catalog  | `~/Library/Application Support/workpot/workpot.db` | `~/.local/share/workpot/workpot.db` |

On Linux, `XDG_CONFIG_HOME` and `XDG_DATA_HOME` replace `~/.config` and `~/.local/share`.

Run `workpot paths` to print the resolved paths on your machine.

To wipe the SQLite catalog (and WAL/SHM) after a schema bootstrap change, use `workpot db reset` or `just db-reset`. See [docs/sync.md](docs/sync.md#database-wipe-schema-bootstrap).

Explicit bootstrap and documentation backfill:

- `workpot settings init` — write a documented default `config.toml` (fails if the file already exists; use `--force` to overwrite)
- `workpot settings --add-comments` — add missing inline documentation to an existing install without changing values

## Editing the file

You can edit `config.toml` at any time, with any editor. It may be a symbolic link to a file elsewhere.

- **The [service](docs/FEATURES.md#service) takes up an edit within seconds**, for every setting on this page. No restart is needed. When the system does not let it watch the file, it looks every 30 seconds and says so in `service.log`.
- **A sync that is already running keeps the settings it has started with.** It only stops cloning and deleting for a remote source that you have edited or removed.
- **A file that cannot be used changes nothing.** The values from before stay in use, and `workpot status` tells the reason until you have fixed the file. This is for a file with a syntax error or an invalid value, and for one that is missing, empty or without `watch_roots`, because that is what a file looks like that is only half written. To have no watch roots, write `watch_roots = []`. Until the file is fixed, commands that change settings, such as `workpot roots add`, fail and leave it alone.
- **When the service starts, there are no values from before.** With an invalid file it does not start, and the command prints the reason. A missing file is created with the defaults, and an empty one means no watch roots. In both cases a later sync removes the repos of the watch roots that are gone, with their tags, notes and pins.
- **Commands keep your edit.** `workpot roots`, `excludes`, `remotes` and `repo remove` read the file again before they change it. Comments, unknown keys and the permissions of the file stay as they are; only the comments of a list entry or a remote source go with it when you remove it.

**Watch roots that you remove in the file.** An edit starts no sync. The repos of such a root leave the catalog, with their tags, notes and pins, with the next sync. That is one that you start, also as a part of `workpot roots add`, or one [in the background](docs/sync.md#in-the-background), which comes at least `service.full_sync_minutes` after the edit, even when the service was started again meanwhile. Put the root back before one of the others, and nothing is lost. `workpot roots remove` removes the repos at once, unless you pass `--skip-prune`. In both cases the folders on the disk stay.

## Configuration file structure

A key that is not in your file has its default, so a new version needs no change of the file. Only `watch_roots` has to be there.

Inline comments in generated `config.toml` files are sourced from [`crates/workpot-core/src/infra/settings.template.toml`](crates/workpot-core/src/infra/settings.template.toml).

```toml
watch_roots = []
excludes = []

remote_sync_ttl_minutes = 15

launch_cmd = "cursor --new-window {path}"
push_cmd = "git -C {path} push origin {branch}"
pull_cmd = "git -C {path} pull origin {branch}"
fetch = "git -C {path} fetch --prune --no-tags --no-write-fetch-head"
max_visible_rows = 15
max_pinned = 5
max_recent_days = 14
min_recent_count = 3
stale_dirty_days = 7

[limits]
max_watch_roots = 100
max_repos = 1000
max_remote_repos = 2000

[service]
active_days = 14
active_refresh_seconds = 60
full_sync_minutes = 30

[merge_requests]
poll_seconds = 90

[notifications]
enabled = true

[migration]
temp_suffix = ".temp"
delete_original = false
bare_repo_template = "{project}/bare.git"
worktree_template = "{project}/wtrees/{worktree}"
project_name_source = "folder_name"
```

## Discovery settings

| Key                      | Default | Description                                                                                                         |
| ------------------------ | ------- | ------------------------------------------------------------------------------------------------------------------- |
| `watch_roots`            | `[]`    | Directories scanned for git repositories. On first run, `~/code` and `~/dev` are added automatically if they exist. |
| `excludes`               | `[]`    | Glob patterns excluded from local catalog sync (e.g. `**/node_modules/**`).                                         |
| `limits.max_watch_roots` | `100`   | Maximum number of watch roots allowed.                                                                              |
| `limits.max_repos`       | `1000`  | Maximum number of cataloged repositories.                                                                           |

See also [docs/sync.md](docs/sync.md) for sync scopes (`sync`, `sync local`, fetch-repo) and what each of them does.

## Remote catalog (`[[remotes]]`)

Each `[[remotes]]` table indexes one GitHub org/user or GitLab group. Manage them with `workpot remotes add|list|set|remove`, or edit `config.toml`. Behaviour is described in [docs/sync.md](docs/sync.md#remote-catalog-sync-sync-remote-catalog).

```toml
[[remotes]]
name = "acme"
provider = "gitlab"
host = "gitlab.example.com"
path = "acme/platform"
clone_root = "~/code/acme"
clone_policy = "manual"
include_archived = true
```

| Key                       | Default              | Description                                                                                                                                               |
| ------------------------- | -------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `name`                    | —                    | Unique label (letters, digits, `.`, `_`, `-`).                                                                                                            |
| `provider`                | —                    | `github` or `gitlab`.                                                                                                                                     |
| `host`                    | provider public host | `github.com` / `gitlab.com`. Set for GitHub Enterprise or self-hosted GitLab.                                                                             |
| `path`                    | —                    | GitHub org/user (single segment), or GitLab group path; subgroups are included.                                                                           |
| `clone_root`              | —                    | Directory clones go under (`~` allowed). Must not overlap another source's `clone_root`.                                                                  |
| `clone_policy`            | `"manual"`           | `manual`, `on_open` (clone when opened) or `auto` (clone during sync). `workpot clone` works in every mode.                                               |
| `include_archived`        | `true`               | Show archived repos. They are always indexed, so archiving is never treated as removal.                                                                   |
| `protocol`                | CLI `git_protocol`   | Optional `ssh` / `https` override. By default Workpot follows `gh config get git_protocol --host <host>` (or `glab`).                                     |
| `remote_sync_ttl_minutes` | `15`                 | Minimum minutes between two remote listings in the syncs that the [service](#service-settings) runs on its own (0 = always). `workpot sync` always lists. |
| `limits.max_remote_repos` | `2000`               | Per-source cap (hard max 50000). A larger listing is rejected and the existing index is kept.                                                             |

## Service settings

What the [service](docs/FEATURES.md#service) does without being asked. It runs once a command has started it; see [docs/sync.md](docs/sync.md#in-the-background).

| Key                              | Default | Description                                                                                                                                                                                            |
| -------------------------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `service.active_days`            | `14`    | A repo is active when it is pinned or was opened with Workpot in the last so many days (0 to 365; 0 = only pinned ones). The service shows changes in active repos within seconds.                     |
| `service.active_refresh_seconds` | `60`    | How often it looks at the git state of the active repos, which also finds edited files (5 to 3600). It looks less often when that would take more than 2 % of the time, but at least every 10 minutes. |
| `service.full_sync_minutes`      | `30`    | Minutes from the end of a full sync to the next one that the service starts (0 to 1440; 0 = never). Such a sync fetches, and clones for `clone_policy = "auto"`. It deletes no clones.                 |

## Merge request settings

The service asks your hosts for your open merge requests; see [docs/sync.md](docs/sync.md#merge-requests).

| Key                           | Default | Description                                                                                                                                                                  |
| ----------------------------- | ------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `merge_requests.poll_seconds` | `90`    | Seconds between two polls of each host where `glab` or `gh` is logged in (30 to 3600). `0` turns polling off; `workpot mrs --refresh` still polls once each time you run it. |

## Notification settings

The service tells you on your desktop when something happens to your merge requests; see [docs/FEATURES.md](docs/FEATURES.md#notifications).

| Key                     | Default | Description                                                                                                                                         |
| ----------------------- | ------- | --------------------------------------------------------------------------------------------------------------------------------------------------- |
| `notifications.enabled` | `true`  | Whether to send notifications. What happens while this is `false` is not told later. A change of the file counts within seconds, without a restart. |

## Display settings

These set the order of `workpot list` and `search`, and how many repos you can pin.

| Key                | Default | Description                                                      |
| ------------------ | ------- | ---------------------------------------------------------------- |
| `max_pinned`       | `5`     | Maximum pinned repositories (1 to 20).                           |
| `max_recent_days`  | `14`    | Recency window (days) for the Recent section (1 to 365).         |
| `min_recent_count` | `3`     | Minimum repos shown in Recent via padding. At most `max_pinned`. |
| `max_visible_rows` | `15`    | Has no effect. Must still be between 1 and 100.                  |
| `stale_dirty_days` | `7`     | Has no effect. Must still be between 1 and 365.                  |

## Launch settings

| Key          | Default                        | Description                                                                               |
| ------------ | ------------------------------ | ----------------------------------------------------------------------------------------- |
| `launch_cmd` | `"cursor --new-window {path}"` | Shell command template for opening a repo. `{path}` is replaced with the repository path. |

## Sync settings

Catalog sync and per-branch push/pull share this section. Catalog scopes (`sync` / `sync local` / `fetch`) are documented in [docs/sync.md](docs/sync.md). Push/pull are **not** catalog sync — they move commits for one branch.

| Key        | Default                                                         | Description                                                                                                                                                                                                                                  |
| ---------- | --------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `fetch`    | `"git -C {path} fetch --prune --no-tags --no-write-fetch-head"` | Shell command template for fetching remotes before git-state refresh. Empty string disables. `{path}` required when non-empty. Before fetch, Workpot verifies each remote has a multi-branch fetch refspec (repairs bare-convert leftovers). |
| `push_cmd` | `"git -C {path} push origin {branch}"`                          | Command template for pushing a branch. Each `{path}` and `{branch}` is replaced inside its argument.                                                                                                                                         |
| `pull_cmd` | `"git -C {path} pull origin {branch}"`                          | Command template for pulling a branch. Each `{path}` and `{branch}` is replaced inside its argument.                                                                                                                                         |

`{path}` resolves to the catalog launch path (worktree for bare repos); for a pull, to the worktree that has the branch checked out. For push/pull, `{branch}` is the branch from `--branch`, else the current one, and both placeholders are required. Push/pull refresh the git state afterwards.

Push and pull commands run without a shell and without a terminal. A placeholder may hold any character that a path or a branch name can have, so do not put one inside a script for `sh -c`; pass it as an argument of its own: `sh -c 'git -C "$0" push origin "$1"' {path} {branch}`.

## Repo migration settings (`[migration]`)

Migration settings control `workpot repo convert`, which switches a repository between a normal checkout and a bare repository plus linked worktree layout.

Path templates are global only — there are no per-repo template overrides in v1.

### Keys and defaults

| Key                             | Default                         | Description                                                                                                                                                                                                                           |
| ------------------------------- | ------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `migration.temp_suffix`         | `".temp"`                       | Suffix appended to the original directory name during conversion. Must not be empty.                                                                                                                                                  |
| `migration.delete_original`     | `false`                         | When `true`, the renamed `.temp` directory is deleted after a successful conversion (including any untracked files it contains). Conversion is blocked if untracked files exist. When `false`, `.temp` is kept for manual inspection. |
| `migration.bare_repo_template`  | `"{project}/bare.git"`          | Path template for the bare git repository. Must contain `{project}`.                                                                                                                                                                  |
| `migration.worktree_template`   | `"{project}/wtrees/{worktree}"` | Path template for the first worktree. Must contain `{project}` and `{worktree}`.                                                                                                                                                      |
| `migration.project_name_source` | `"folder_name"`                 | Source for `{project}`: `folder_name` uses the directory name; `alias` uses the workpot alias (falls back to folder name if unset).                                                                                                   |

Files from version 0.0.9 or older can also have `allow_conversion_to_bare_repo`, `allow_conversion_to_local_repo` and `default_repo_layout`. They have no effect any more, and you can delete them.

### Template variables

- `{project}` — project name from `project_name_source`.
- `{worktree}` — sanitized branch name (slashes replaced with dots; a short hash suffix is appended on collision).

Resolved paths must stay under the parent directory of the source repository. Templates containing `../` are rejected.

### Template examples

**Example A** (nested, recommended):

```toml
[migration]
bare_repo_template = "{project}/bare.git"
worktree_template = "{project}/wtrees/{worktree}"
```

For project `my-project-test` on branch `feature/my-branch`:

- Bare repo: `my-project-test/bare.git`
- Worktree: `my-project-test/wtrees/feature.my-branch`

**Example B** (flat sibling):

```toml
[migration]
bare_repo_template = "{project}.git"
worktree_template = "{project}.{worktree}"
```

Same project and branch:

- Bare repo: `my-project-test.git`
- Worktree: `my-project-test.feature.my-branch`

### Conversion command

- Repository must be registered (`workpot repo add`) before conversion.

```bash
# Normal checkout → bare + worktree
workpot repo convert <path> --to bare

# Bare + worktree → normal checkout
workpot repo convert <path> --to local

# Preview resolved paths and preflight without changes
workpot repo convert <path> --to bare --dry-run
```

### Preflight gate

Conversion is blocked unless all of the following are true:

- No dirty state in any worktree (for bare repos, all linked worktrees are checked).
- Repository must have at least one commit (unborn HEAD is rejected).
- Normal repositories must be on a named branch (detached HEAD is rejected).
- Every local branch has an upstream and is not ahead of it.
- No stash entries exist.
- When `migration.delete_original = true`, no untracked files may exist in any worktree (they would be deleted with the `.temp` directory).

Dry-run checks the same path collisions as a real run, including an existing `{original}{temp_suffix}` directory.

### Bare repo launch path

When opening a bare catalog entry, Workpot launches the linked worktree whose checked-out branch matches the catalog `branch` field. If `branch` is unset, the first linked worktree is used — for repos with multiple worktrees, ensure git state is refreshed (`workpot sync`) so the catalog branch is current.

### Recovery from interrupted conversion

If the process crashes mid-conversion, the original directory is renamed to `{original}{temp_suffix}` (for example `my-project.temp`) and the catalog still points at the original path.

To recover:

1. Restore the original layout: `mv my-project.temp my-project`
2. Or register the renamed directory while you decide: `workpot repo add my-project.temp`

On successful conversion, the catalog is updated to the new path. On failure, the catalog is left unchanged and the `.temp` directory remains on disk.
