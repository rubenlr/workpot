# Sync

Workpot sync keeps the local catalog and git metadata up to date. You run it when the catalog should catch up with the disk at once. While the [service](FEATURES.md#service) runs, it also syncs on its own; see [In the background](#in-the-background).

## Scopes

| Scope                 | Meaning                                                    | Status                              |
| --------------------- | ---------------------------------------------------------- | ----------------------------------- |
| `sync-local-catalog`  | Watch-root scan + catalog merge + project attach + git     | Implemented (`workpot sync local`)  |
| `sync-remote-catalog` | Index GitHub orgs / GitLab groups (no clone required)      | Implemented (`workpot sync remote`) |
| `fetch-repo`          | Per-repo fetch via `Config.fetch` before git-state refresh | Implemented                         |
| `sync` (full)         | Orchestrator: remote catalog, then local catalog           | Implemented (`workpot sync`)        |

Push/pull via tray/`repo_sync` is **not** a catalog sync scope — those commands move commits for one branch.

```bash
workpot sync         # full orchestrator: remote catalog, then local catalog
workpot sync local   # local catalog sync only
workpot sync remote  # remote catalog only (index, auto-clone per source policy)

workpot sync --prune-local  # also delete clones of deleted repos, in this run only
```

Tray **panel open**, tray **Sync** / Cmd+R, and `workpot sync` all run the **same** full catalog sync (not a git-only refresh). Only the one of the panel [keeps repos](#what-gets-into-the-catalog) whose watch root is no longer configured. Concurrent runs in the tray are guarded so overlapping triggers skip.

`workpot sync` asks the [service](FEATURES.md#service) to do the work. Syncs run there one at a time, and when the same sync is asked for twice, both commands get the result of one run (not with `--prune-local`). A sync goes on when you end the command with Ctrl-C. Only with `--prune-local`, it does not start any more when it still waits for its turn, and deletes no further clones. The command, like `workpot roots add`, shows watch roots and repos that the sync had to skip and fetches that failed as `warning:` lines; everything else that the service has to say is in `service.log` beside the database.

## In the background

As long as the service runs, it keeps the catalog current without being asked. [`[service]`](../SETTINGS.md#service-settings) in `config.toml` has the intervals. The tray app does none of this yet.

**Active projects.** A project is active when one of its repos is pinned or was opened with Workpot in the last 14 days. The service watches their git directories, not their files. A commit, a switched branch, a fetch, or a new worktree shows up within seconds. Edited files show up when git writes to the index, or else within a minute, when the service looks at every active project. It only reads: it fetches nothing here, and never takes a lock that could get in the way of your git commands.

When the system lets the service watch no more folders, it looks at the remaining projects regularly instead, and `workpot status` says so. On Linux, `fs.inotify.max_user_watches` is the limit.

**Full sync.** 30 minutes after the last full sync has ended, the service runs the next one. It does the same as `workpot sync`, except that it lists a remote source only when the last listing is older than `remote_sync_ttl_minutes`. So:

- It fetches every repo, and clones the new repos of sources with `clone_policy = "auto"`. With the default `fetch` command, remote-tracking branches that are gone from the remote go here as well (`--prune`), and your `FETCH_HEAD` stays as it is.
- It deletes no clones. Only a sync that you start with [`--prune-local`](#deleting-clones-of-deleted-repos---prune-local) does that.
- It keeps repos that you have added with `workpot repo add` when their folder is missing, because that may be on a drive that is not connected. `workpot sync` removes them.
- It makes way when you ask for something that needs its turn, such as `workpot sync`, and starts again a minute later.
- A sync that failed is not repeated before the next 30 minutes are over. `workpot status` shows what went wrong, including clones that failed.
- After the machine wakes up, a sync that is overdue runs once.

- After you have edited `config.toml`, the next one comes a whole interval later, so that you can take back a mistake such as a missing watch root. One that is running goes on with the settings from before. See [SETTINGS.md](../SETTINGS.md#editing-the-file).

Set `full_sync_minutes = 0` to turn it off.

**Nobody is there to answer.** Git, `gh` and `glab` cannot ask for anything in the service; they fail instead. SSH runs with `BatchMode=yes`, unless you have set an SSH command of your own (`GIT_SSH_COMMAND`, `GIT_SSH` or `core.sshCommand`), which is used as it is. A program that they use can still ask you, though: an SSH agent that wants every use of a key confirmed, a security key that waits for a touch, or a keychain. If that comes up every 30 minutes, set `full_sync_minutes = 0`, or `fetch = ""`. A fetch ends after 10 minutes, a listing after 5, and a clone after an hour.

## Local catalog sync (`sync-local-catalog`)

### Pipeline

Phased run (locks released between phases):

1. **Discover** — walk watch roots; plan upserts/removes
2. **Merge** — write locations into the catalog, then **attach** each location to a project and **merge** projects whose remote sets overlap
3. **Fetch + git refresh** — optional `Config.fetch`, then parallel HEAD/dirty/ahead/behind
4. **Persist** — write git columns on locations; replace per-location **worktrees** and **branches**; prune empty projects

### When to run it

Run a local/full sync when:

- You cloned, moved, or deleted repos under a watch root outside Workpot
- The tray or `workpot list` looks stale
- You changed `excludes` and want the catalog to match

When you are only adding a **new watch root**, prefer `workpot roots add <path>`. That command syncs the local catalog as part of add, so you usually do not need a separate full sync just for that root.

### What it walks

Workpot walks each path in `watch_roots` (see [SETTINGS.md](../SETTINGS.md#discovery-settings)).

- Roots that cannot be read are skipped with a warning; the rest of the run continues, and repos under such a root stay in the catalog.
- Built-in exclude globs and your `excludes` list are applied during the walk (for example `**/node_modules/**`, `**/target/**`).
- Descent stops when a git worktree or bare repository is found. Nested repos inside another repo are **not** cataloged as separate entries.
- Bare repositories also pull in their linked worktrees as candidates, even those outside every watch root.

### What gets into the catalog

After the walk, Workpot merges candidates into `locations`:

- **New** scan paths are added.
- **Existing** scan paths are updated (name / git common dir).
- **Manual** registrations (`workpot repo add`) stay manual even if the same path is rediscovered under a watch root.
- Rows are removed when one of these holds:
  - The path has vanished from disk, unless a sync [in the background](#in-the-background) finds that for a manual repo, or it is under a watch root that cannot be read in this run (for example on a volume that is not mounted).
  - The repo was found by a scan, is under a watch root that was scanned, and was not seen this run (deleted, excluded, or no longer a git repo).
  - The repo was found by a scan and no configured watch root accounts for it any more, for example after you have removed the root [in `config.toml`](../SETTINGS.md#editing-the-file). The sync that runs when you open the tray panel keeps it. A linked worktree outside every watch root stays as long as the scan finds its bare repository and that still lists the worktree. It also stays when the bare repository or its watch root cannot be read in this run.
- Manual repos **outside** all watch roots are kept if they still exist and are valid git; otherwise they are cleaned up.

Then each location is attached to a **project** (remote-rooted identity). See [Projects](#projects-and-schema) below.

### Fetch + git refresh

After the catalog merge commits, Workpot optionally fetches remotes (`Config.fetch`, see below), then re-reads branch, dirty, ahead, and behind for all non-excluded locations (in parallel). Persist then replaces `worktrees` / `branches` for each location.

- Empty `fetch` disables the fetch step.
- A failure on one repo counts as a git error in the summary and does **not** abort the rest of the refresh.
- The `limits.max_repos` cap is checked **before** any catalog writes for that run. If the projected count would exceed the cap, sync aborts with no catalog mutation (an audit row may still record the cap failure).

### Output and exit codes

On success, stdout looks like:

```text
sync: +N -M skipped K / git: R refreshed, E errors
```

(`workpot sync local` prints `sync local:` with the same fields.)

| Field         | Meaning                                              |
| ------------- | ---------------------------------------------------- |
| `+N`          | Locations newly added                                |
| `-M`          | Locations removed                                    |
| `skipped K`   | Candidates skipped (for example git unavailable)     |
| `R refreshed` | Locations whose git state was refreshed successfully |
| `E errors`    | Per-location git refresh failures                    |

Exit codes:

- **0** — success, including empty watch roots
- **1** — projected repo count exceeds `limits.max_repos` (catalog unchanged for that run)
- **non-zero** — other failures

If the catalog merge succeeds but a later git-persist step fails, the merge may already be committed while git columns stay as they were. Re-run `workpot sync` after fixing the problem.

## Projects and schema

Catalog identity is **project + locations**, not one row collapsed by remote URL.

| Table             | Role                                                                 |
| ----------------- | -------------------------------------------------------------------- |
| `projects`        | Remote-rooted identity (`id` = sha256 of root remote; name, created) |
| `project_remotes` | Root + fork/alias URLs (`role` = `root` \| `fork`)                   |
| `locations`       | Checkout paths (path-as-identity; git HEAD columns; `project_id`)    |
| `worktrees`       | Linked worktrees per location (`path`, `head_branch`)                |
| `branches`        | Local/remote refs per location (`kind`, `tip_oid`, `remote_name`)    |

### Root election and merge

On attach (create):

- **Root election:** named remote `upstream` → `origin` → first by remote name. No usable remotes → `local:{git_common_dir}`.
- Non-root remotes are stored as **forks** on `project_remotes`.
- Attach matches if any location remote equals a project's root or any known fork/alias. Multi-project conflict picks a winner; it does **not** merge during attach.

After all attaches:

- Projects whose remote URL sets **overlap** are merged (connected components). Upstream-rooted survivors keep their root sticky across fork overlap.

## Fetch-repo (`fetch-repo`)

`Config.fetch` defaults to `git -C {path} fetch --prune --no-tags --no-write-fetch-head`. During batch git refresh (local catalog sync / tray background sync), Workpot runs this template per location before querying git state.

- Set `fetch = ""` to disable.
- Non-empty values must include `{path}`.
- Before each fetch, Workpot verifies every remote has a multi-branch fetch refspec (`+refs/heads/*:refs/remotes/<name>/*`) and rewrites missing or single-branch mappings (typical after bare conversion).
- Failures are soft: `workpot sync` shows each as a warning, and the git state is then the one of the last fetch.

## Full sync (`sync`)

`workpot sync`, tray Sync / Cmd+R, and panel open call the same orchestrator: the remote catalog runs first (so fresh clones are picked up), then the local catalog sync. A remote failure never blocks the local pass; it is reported per source.

Panel open honours `remote_sync_ttl_minutes` (default 15) so opening the panel does not hit the network every time, and so do the syncs of the service. `workpot sync`, tray **Sync** and `Cmd+R` always list remotes.

## Remote catalog sync (`sync-remote-catalog`)

Point Workpot at a GitHub org/user or a GitLab group and every repo under it appears in the catalog **without being cloned**. GitLab groups are indexed recursively, subgroups included.

Workpot never handles credentials: it shells out to the `gh` / `glab` CLIs you already have, so you must be logged in for the host (`gh auth login`, `glab auth login --hostname <host>`). A missing CLI or login is reported as a soft per-source error. The tray app looks for the CLIs in `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin` as well as `PATH`.

```bash
workpot remotes add acme/platform --provider gitlab --host gitlab.example.com \
  --clone-root ~/code/acme --policy on-open
workpot remotes list
workpot remotes set platform --policy auto
workpot remotes remove platform          # local clones stay as ordinary repos
workpot clone acme/platform/billing-api  # clone one indexed repo (any policy)
```

Sources live in `config.toml` as `[[remotes]]` (see [SETTINGS.md](../SETTINGS.md#remote-catalog-remotes)).

### Pipeline (per source)

1. **List** — `gh api` / `glab api` with pagination; no database lock is held while talking to the network.
2. **Index** — upsert into `remote_repos`; repos missing from a _complete_ listing are marked gone. An empty listing, a listing above `limits.max_remote_repos`, or any CLI error leaves the existing index untouched.
3. **Prune** (only with `--prune-local`) — see below.
4. **Auto-clone** (when `clone_policy = "auto"`) — up to 4 clones in parallel; repos matching your `excludes` are skipped so `workpot repo remove` is respected.

### Clone policies

| Policy    | What happens automatically                                             |
| --------- | ---------------------------------------------------------------------- |
| `manual`  | Nothing. Clone from the tray or with `workpot clone`.                  |
| `on_open` | Opening a not-cloned repo (tray row / `workpot open`) clones it first. |
| `auto`    | Every indexed repo is cloned during sync.                              |

The tray **Clone** button and `workpot clone` work under every policy. Clones land in `<clone_root>/<remote path relative to the source path>`, are registered in the catalog, and use the transport (`ssh` / `https`) configured in the CLI for that host (`gh|glab config get git_protocol`) unless the source sets `protocol`.

### Cloned vs. not cloned

A repo counts as cloned when a cataloged checkout has the same normalized remote URL (SSH, HTTPS and `.git` forms match), so a repo you cloned by hand is recognised too. Not-cloned repos show in the tray under **Not cloned** and in `workpot list` / `search` as `☁️ … (not cloned)`.

### Deleting clones of deleted repos (`--prune-local`)

When a repo disappears from its host, its local clone stays and is shown as "removed upstream". No sync deletes it: not `workpot sync`, not the tray, and not the service [in the background](#in-the-background). There is no setting that changes this.

To delete such clones, ask for it:

```bash
workpot sync --prune-local         # full sync
workpot sync remote --prune-local  # remote catalog only
```

This counts for that one run. At its end, it lists every clone whose repo is gone, with a `deleted:` line, or a `kept:` line with the reason:

```text
deleted: /Users/me/code/acme/old-api
kept: /Users/me/code/acme/old-web (branch wip has no upstream)
```

A clone is deleted only when **all** of these hold:

- its repo is absent from a complete listing that is not empty, **and** a direct lookup of that repo returns 404 while you are logged in. A host that is not reachable, for example without a VPN, has not deleted anything; neither has one that answers with another error;
- the source still points to the host that had the repo;
- the `origin` of the clone is that repo, and not a fork of it;
- it is a plain checkout under the source's `clone_root` (bare layouts and repos with linked worktrees are kept);
- no uncommitted changes, no files whose changes git was told to ignore (`--skip-worktree`, `--assume-unchanged`, sparse checkout), no untracked files, no stash, and no merge/rebase/cherry-pick in progress or conflicted files;
- every local branch has an upstream, nothing is ahead of it, and the commits of every other ref are on a remote-tracking branch as well;
- HEAD is not detached at a commit missing from every remote-tracking branch, and no local tag points at such a commit;
- no submodules (`.gitmodules` or a non-empty `.git/modules`), and no other repo in one of its folders, ignored folders included.

GitHub and GitLab also answer 404 for a repo that your account may not see. So a clone that is clean and fully pushed is deleted as well when you lose access to its repo, or log `gh` or `glab` in with another account.

A clone whose folder does not exist gets a `missing:` line and leaves the catalog. When the `clone_root` is missing too, for example on a disk that is not mounted, the clone is kept.

When you have changed a source in `config.toml` or with `workpot remotes` while the sync runs, it deletes nothing more for that source.

Any check that cannot be completed (for example an unreadable linked worktree entry) keeps the clone.

Git-ignored files (build output, a local `.env`) are deleted together with the clone. Repos that were _moved_ upstream appear as a new not-cloned repo, and the old clone is pruned only if it passes the checks above.

## Related commands

- `workpot roots add|remove` — roots decide what a local sync scans. Add syncs as part of the operation. Remove also drops the repos that a scan found only because of that root, including outside worktrees of its bare repositories (unless you pass `--skip-prune`). It works for a root whose folder is gone too.
- `workpot repo add|remove` — manual add registers a path even when excludes would skip it; remove deletes the catalog row and adds exclude globs so a later rescan does not re-add it.
- `workpot excludes` — manage scan-only exclude globs (list / remove).
- Tray push/pull — per-branch `repo_sync`, not catalog sync.

## Where data lives

Run `workpot paths` for the resolved locations on your machine. Settings live in `config.toml`; the catalog is SQLite. Details and defaults are in [SETTINGS.md](../SETTINGS.md).

Remote listings keep an audit row per source in `remote_sync_runs` (status, counts, error); `workpot remotes list`, `workpot status` and the tray show the last result.

Each successful (and many failed) local catalog sync runs leave an audit trail in the database (`local_catalog_sync_runs` and per-path `local_catalog_sync_changes`) so you can see what a run added, removed, or skipped without inspecting the schema yourself. `workpot status` shows when the last one ended and why it failed.

### Database wipe (schema bootstrap)

Schema changes apply automatically on start through the versioned migration chain (`user_version`, one `M::up` per step; add a new `NNN_*.sql` and bump `LATEST_SCHEMA_VERSION` for each change). A catalog this build cannot migrate in place (e.g. the pre-`locations` `repos` schema, or a corrupt stamp) is rebuilt: the DB file is first copied to `workpot.db.pre-migration-v<N>.bak`, then recreated empty, so run `workpot sync` afterwards to repopulate it. A catalog written by a _newer_ build is never touched; the app refuses to start instead.

To wipe the local DB manually (quit the tray first):

```bash
workpot db reset   # deletes workpot.db + WAL/SHM; quit tray first if locked
just db-reset      # same via justfile
```

Idempotent if the DB is already absent. A running service deletes its own files and starts a new, empty catalog. Without one, or when the catalog keeps the service from starting, the command deletes the files itself. Then re-run `workpot sync` (or open the tray) to rebuild the catalog.
