# Sync

Workpot sync keeps the local catalog and git metadata up to date. You run it when the catalog should catch up with the disk at once. While the [service](FEATURES.md#service) runs, it also syncs on its own; see [In the background](#in-the-background).

## Scopes

| Scope                 | Meaning                                                    | Status                              |
| --------------------- | ---------------------------------------------------------- | ----------------------------------- |
| `sync-local-catalog`  | Watch-root scan + catalog merge + project attach + git     | Implemented (`workpot sync local`)  |
| `sync-remote-catalog` | Index GitHub orgs / GitLab groups (no clone required)      | Implemented (`workpot sync remote`) |
| `fetch-repo`          | Per-repo fetch via `Config.fetch` before git-state refresh | Implemented                         |
| `sync` (full)         | Orchestrator: remote catalog, then local catalog           | Implemented (`workpot sync`)        |

`workpot pull` and `workpot push` are **not** a catalog sync scope — they move commits for one branch.

```bash
workpot sync         # full orchestrator: remote catalog, then local catalog
workpot sync local   # local catalog sync only
workpot sync remote  # remote catalog only (index, auto-clone per source policy)

workpot sync --prune-local  # also delete clones of deleted repos, in this run only
```

`workpot sync` asks the [service](FEATURES.md#service) to do the work. Syncs run there one at a time, and when the same sync is asked for twice, both commands get the result of one run (not with `--prune-local`). A sync goes on when you end the command with Ctrl-C. Only with `--prune-local`, it does not start any more when it still waits for its turn, and deletes no further clones. The command, like `workpot roots add`, shows watch roots and repos that the sync had to skip and fetches that failed as `warning:` lines; everything else that the service has to say is in `service.log` beside the database.

## In the background

As long as the service runs, it keeps the catalog current without being asked. [`[service]`](../SETTINGS.md#service-settings) in `config.toml` has the intervals.

**Active projects.** A project is active when one of its repos is pinned or was opened with Workpot in the last 14 days. The service watches their git directories, not their files. A commit, a switched branch or a fetch shows up within seconds. A new worktree is listed after the next sync that finds it. Edited files show up when git writes to the index, or else within a minute, when the service looks at every active project. It only reads: it fetches nothing here, and never takes a lock that could get in the way of your git commands.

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

**Merge requests.** The service also asks your hosts for your open merge requests every 90 seconds. See [merge requests](#merge-requests).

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
- `workpot list` looks stale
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
  - The repo was found by a scan and no configured watch root accounts for it any more, for example after you have removed the root [in `config.toml`](../SETTINGS.md#editing-the-file). A linked worktree outside every watch root stays as long as the scan finds its bare repository and that still lists the worktree. It also stays when the bare repository or its watch root cannot be read in this run.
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

`Config.fetch` defaults to `git -C {path} fetch --prune --no-tags --no-write-fetch-head`. During batch git refresh (local and full sync), Workpot runs this template per location before querying git state.

- Set `fetch = ""` to disable.
- Non-empty values must include `{path}`.
- Before each fetch, Workpot verifies every remote has a multi-branch fetch refspec (`+refs/heads/*:refs/remotes/<name>/*`) and rewrites missing or single-branch mappings (typical after bare conversion).
- Failures are soft: `workpot sync` shows each as a warning, and the git state is then the one of the last fetch.

## Full sync (`sync`)

The remote catalog runs first (so fresh clones are picked up), then the local catalog sync. A remote failure never blocks the local pass; it is reported per source.

`workpot sync` always lists remotes. The syncs that the service runs [on its own](#in-the-background) honour `remote_sync_ttl_minutes` (default 15).

## Remote catalog sync (`sync-remote-catalog`)

Point Workpot at a GitHub org/user or a GitLab group and every repo under it appears in the catalog **without being cloned**. GitLab groups are indexed recursively, subgroups included.

Workpot never handles credentials: it shells out to the `gh` / `glab` CLIs you already have, so you must be logged in for the host (`gh auth login`, `glab auth login --hostname <host>`). A missing CLI or login is reported as a soft per-source error. The service looks for the CLIs in `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin` as well as `PATH`.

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

| Policy    | What happens automatically                                  |
| --------- | ----------------------------------------------------------- |
| `manual`  | Nothing. Clone with `workpot clone`.                        |
| `on_open` | Opening a not-cloned repo (`workpot open`) clones it first. |
| `auto`    | Every indexed repo is cloned during sync.                   |

`workpot clone` works under every policy. Clones land in `<clone_root>/<remote path relative to the source path>`, are registered in the catalog, and use the transport (`ssh` / `https`) configured in the CLI for that host (`gh|glab config get git_protocol`) unless the source sets `protocol`.

### Cloned vs. not cloned

A repo counts as cloned when a cataloged checkout has the same normalized remote URL (SSH, HTTPS and `.git` forms match), so a repo you cloned by hand is recognised too. Not-cloned repos show in `workpot list` and `search` as `☁️ … (not cloned)`.

### Deleting clones of deleted repos (`--prune-local`)

When a repo disappears from its host, its local clone stays, and `workpot remotes list` counts it as `removed-upstream`. No sync deletes it: not `workpot sync`, and not the service [in the background](#in-the-background). There is no setting that changes this.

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

## Merge requests

Workpot knows the open merge requests (GitLab) and pull requests (GitHub) that you wrote, are assigned to or are asked to review. Both are called MR here. `workpot mrs` lists them, and `workpot list` shows them next to their checkout.

Like the remote catalog, this uses the logins of `glab` and `gh`. Workpot only reads.

### Which hosts are polled

The service polls a host every 90 seconds ([`merge_requests.poll_seconds`](../SETTINGS.md#merge-request-settings)). You do not have to set up anything. It polls a host when both are true:

- A repo in the catalog has a remote on it, as the last sync has seen it, or one of your `[[remotes]]` sources is on it.
- `glab` or `gh` has a login for it. The service asks them for that before each poll, and they answer from their own files and your keychain. So a host without a login is never contacted, and neither is a server that is no GitLab or GitHub.

A new login is found within 5 minutes, or at once with `workpot mrs --refresh`. This goes also for a login that the host did not accept any more. With a longer `poll_seconds`, it takes that long.

A token in a variable such as `GITLAB_TOKEN` or `GH_ENTERPRISE_TOKEN` counts when the service has that variable. `GITLAB_HOST` or `GH_HOST` says which server it is for, and Workpot then polls no other one with it. Without that, it counts for gitlab.com, and for a server that is in the configuration of `glab` or `gh` or is a `[[remotes]]` source. `GH_TOKEN` always counts for github.com.

So with `GITLAB_TOKEN` and `GITLAB_HOST` set, `workpot mrs` says that other GitLab servers have no valid login, also after you have logged in there. `glab` would send them the token from the variable. Log in with `glab auth login` for all servers instead, and start the service without these variables.

### When a host does not answer

- The MRs stay as they were told last. `workpot mrs` shows them, says from when they are, and ends with exit code 0.
- After each failure, the service waits twice as long for this host, from 3 up to 15 minutes. After a success it is back at 90 seconds. The wait also holds over a restart, except when a host answers and limits the requests only after that. Other hosts are not affected.
- `workpot mrs --refresh` does not wait, for example when the VPN is up again. Only when the host limits the number of requests does it leave the host alone until the wait is over, and says so.
- The first failure is a warning in the log, and those after it are there with `RUST_LOG=workpot_service=debug`.
- After the machine starts or wakes up, the service waits a minute for the network and then polls each host once. `next_attempt_at` in the JSON output does not include that minute.

### What is stored

| Table            | Role                                                                                            |
| ---------------- | ----------------------------------------------------------------------------------------------- |
| `merge_requests` | One row per host, project and number, with what the host said and when (`fetched_at`)           |
| `mr_hosts`       | Per host: your user name there, the last success, the last error, and when to ask the next time |

MRs belong to a project on a host, not to a folder. So there are also MRs of repos that you have not cloned, and removing a repo from the catalog removes no MR. `workpot db reset` deletes all of them; the open ones come back with the next answer, the merged ones do not.

A fact that the host did not tell stays unknown and never counts as "no". There is one exception: hosts check only now and then whether a branch has conflicts, and answer "still checking" until then. For the same head commit, Workpot keeps what the host said last, or the status would go back and forth. After a new commit, it waits for the new answer. When somebody pushes to the target branch, the last answer counts until the host has checked again, so for that long `ready` can be out of date. Approvals, pipeline and requested changes are always from the last answer, unless the host reported an error and left them out: then the last known ones count for the same head commit.

When an open MR is missing in an answer, Workpot looks it up, at most 20 per answer:

- Merged or closed: it is kept for 180 days, so that Workpot still knows what became of a branch.
- Being merged: it is looked up again next time.
- Still open: it no longer concerns you, for example because a review request was withdrawn. It is not listed any more, but comes back when the host lists it again. The same goes for an MR that the host does not find. The row is deleted after 30 days. Until then, an MR that you wrote or are assigned to is looked up again, at most every 10 minutes, so that Workpot learns when it was merged.

A host can say that its answer has gaps, for example when an organisation wants a single sign-on first. An MR that is missing there is still looked up, but at most every 10 minutes, and only "merged" and "closed" count.

With another login on the same host, the open MRs of the former user are no longer listed.

### Status

Each open MR has one status. It is worked out from the stored facts and not stored. The first line that fits counts:

| Status      | You wrote it or are assigned to it                           | You are only a reviewer                     |
| ----------- | ------------------------------------------------------------ | ------------------------------------------- |
| `draft`     | It is a draft                                                | It is a draft                               |
| `failing`   | The pipeline failed, or the branch has conflicts             | (not used)                                  |
| `needs_you` | It waits for you, see below                                  | Your review is missing                      |
| `ready`     | It has the approvals that it needs, and the host would merge | (not used)                                  |
| `waiting`   | Everything else, also when a fact is not known               | Everything else, also after your own review |

- One of yours is `needs_you` when changes were requested, when open discussions block the merge, when it needs a rebase, or when a pipeline that has to succeed was cancelled or waits for somebody to start a job.
- GitHub does not say why it blocks a merge. When it does and there are open discussions, the status is `needs_you`. Of more than 50 discussions, Workpot reads the first 50.
- `ready` is what the host says. Checks that still run or were cancelled do not prevent it when the host would merge anyway.
- MRs from dependency bots (Renovate, Dependabot) follow the same rules. `workpot mrs` lists them in a section of their own.

### Which checkout belongs to an MR

An MR belongs to every checkout and linked worktree that has its branch checked out, if the project of the branch is one of the remotes of the repo. It does not matter whether the remote uses SSH or HTTPS. There are three special cases:

- **The branch is from a fork, and the repo has remotes for both the fork and the project:** when a branch of that name was fetched from any remote, or it is called `main`, `master`, `develop` or `trunk`, the checked out commit has to be the head commit of the MR. A remote-tracking branch of that name at the head commit does as well, except for those four names. So a match can be missing until the next fetch.
- **The branch is from a fork that is not a remote:** a checkout of the project at the head commit of the MR counts, whatever its branch is called. Branches that the project itself has do not count, because they have the same commit after some merges, unless the name is the one in the fork as well.
- **No remote has the URL of the project,** because it was renamed or because the remote uses a host name from your SSH configuration: the branch has to have the same name, and it or its remote-tracking branch the head commit of the MR. `git remote set-url` helps when a match comes and goes.

In a repo that has a remote for the project, the target branch of an MR from a fork is never its checkout, not even when the branch in the fork has the same name.

## Related commands

- `workpot roots add|remove` — roots decide what a local sync scans. Add syncs as part of the operation. Remove also drops the repos that a scan found only because of that root, including outside worktrees of its bare repositories (unless you pass `--skip-prune`). It works for a root whose folder is gone too.
- `workpot repo add|remove` — manual add registers a path even when excludes would skip it; remove deletes the catalog row and adds exclude globs so a later rescan does not re-add it.
- `workpot excludes` — manage scan-only exclude globs (list / remove).
- `workpot pull|push` — one branch of one repo, not catalog sync.
- `workpot mrs` — your open merge requests; `--refresh` polls the hosts first.

## Where data lives

Run `workpot paths` for the resolved locations on your machine. Settings live in `config.toml`; the catalog is SQLite. Details and defaults are in [SETTINGS.md](../SETTINGS.md).

Remote listings keep an audit row per source in `remote_sync_runs` (status, counts, error); `workpot remotes list` and `workpot status` show the last result.

Each successful (and many failed) local catalog sync runs leave an audit trail in the database (`local_catalog_sync_runs` and per-path `local_catalog_sync_changes`) so you can see what a run added, removed, or skipped without inspecting the schema yourself. `workpot status` shows when the last one ended and why it failed.

### Database wipe (schema bootstrap)

Schema changes apply automatically on start through the versioned migration chain (`user_version`, one `M::up` per step; add a new `NNN_*.sql` and bump `LATEST_SCHEMA_VERSION` for each change). A catalog this build cannot migrate in place (e.g. the pre-`locations` `repos` schema, or a corrupt stamp) is rebuilt: the DB file is first copied to `workpot.db.pre-migration-v<N>.bak`, then recreated empty, so run `workpot sync` afterwards to repopulate it. A catalog written by a _newer_ build is never touched; the service refuses to start instead.

To wipe the local DB manually:

```bash
workpot db reset   # deletes workpot.db + WAL/SHM
just db-reset      # same via justfile
```

Idempotent if the DB is already absent. A running service deletes its own files and starts a new, empty catalog. Without one, or when the catalog keeps the service from starting, the command deletes the files itself. Then re-run `workpot sync` to rebuild the catalog.
