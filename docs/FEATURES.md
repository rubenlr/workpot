# Workpot features

Workpot is a local service and a CLI for engineers who juggle many git repositories, on macOS and Linux. This page lists what it does today. For install steps see [INSTALL.md](../INSTALL.md); for every config key see [SETTINGS.md](../SETTINGS.md).

Everything is local: the catalog lives in SQLite on disk and config is a TOML file. Nothing needs an account; the only network use is git with the remotes you already have, and the `gh` / `glab` CLIs you already use. They ask the hosts where you are logged in for your [merge requests](#merge-requests) and, if you configure remote sources, for repos.

## Contents

- [Surfaces](#surfaces)
- [Discovery and catalog](#discovery-and-catalog)
- [Remote catalog](#remote-catalog)
- [Git awareness](#git-awareness)
- [Finding a repo](#finding-a-repo)
- [Merge requests](#merge-requests)
  - [Notifications](#notifications)
- [Launching](#launching)
- [Organizing repos](#organizing-repos)
- [Branches and worktrees](#branches-and-worktrees)
- [Bare / worktree conversion](#bare--worktree-conversion)
- [Configuration](#configuration)
- [Not yet available](#not-yet-available)

## Surfaces

| Surface | What it is                                                                                              |
| ------- | ------------------------------------------------------------------------------------------------------- |
| CLI     | `workpot`. Every command and its options are in `workpot --help` and `workpot <command> --help`.        |
| JSON    | `--json` on `list`, `search`, `mrs` and `status`, for scripts. [json-output.md](json-output.md) has every key. |
| Socket  | Requests and change events for your own programs. [api.md](api.md) describes the protocol.              |

All of them are one binary and one catalog.

### Service

A local service does the work of the CLI and answers its requests on a Unix socket. You do not have to start it: the first command that needs the catalog does, and the service then keeps running for the next ones. The CLI never opens the catalog itself.

- `workpot status` shows whether the service runs, its version and uptime, the running and the last syncs, how many repos are dirty, ahead or behind, repos with git errors, when each host last answered about merge requests, a desktop notification that could not be shown, and problems such as a failed sync. It starts no service, does not wait for a sync and looks at no repo. It exits with 3 when there is a service that does not tell its status; [docs/json-output.md](json-output.md#service-states) lists the cases.
- While it runs, it keeps the catalog current: changes in the repos that you work with show up within seconds, and a full sync with fetch runs every 30 minutes. That one also clones where a remote source asks for it. See [docs/sync.md](sync.md#in-the-background).
- `workpot settings`, `--help` and `--version` need no service. `workpot db reset` uses a running one but starts none.
- A service that a command has started writes to `service.log` beside the database. The log starts afresh when it is larger than 5 MB.
- The service works with the environment of the command that started it (`PATH`, SSH agent, `RUST_LOG`). A change of these needs a restart: run `workpot serve --stop`, and the next command starts a new service.
- It takes up an edit of `config.toml` within seconds. While the file cannot be used, it keeps the values from before, and `workpot status` tells why. See [SETTINGS.md](../SETTINGS.md#editing-the-file).
- The service has no terminal, so git cannot ask for a password, the passphrase of a key or an unknown host there; it fails instead. Use an SSH agent or a credential helper. When git fails because the SSH agent has changed since the service started, run `workpot serve --stop`.
- Hooks, such as `pre-push`, run with the `PATH` of the service. One that a supervisor has started often has a short `PATH`, and a hook then ends with `command not found`. Give the supervisor the `PATH` you need, call the tools by their full path in the hook, or run `git push` yourself.
- Run `workpot` without `sudo`. As root it refuses to start a service in the home directory of another user, because the files of that service would then belong to root.
- Ctrl-C ends the command, not a sync, clone, pull or push that the service has begun. A command that still waits for its turn does nothing any more.
- After an upgrade, a command may find a service that is too old or too new for it, or that does not know the command yet. It then says how to restart the service. If `brew services` runs it, use `brew services restart workpot`.
- `workpot serve` runs the service in the foreground, for example under a supervisor.
- The socket is `workpot.sock` beside the database, and only you can open it. Set `WORKPOT_SOCKET` to use another path, for example when your home path is too long for a socket (about 100 bytes). Pick a directory that only you can write to, and another path for each catalog.
- One service runs per catalog. A second `workpot serve` waits and takes over when the first ends; `workpot serve --autostart` exits instead when the first one answers.
- `workpot serve --stop`, Ctrl-C or SIGTERM stops it.
- Syncs run one at a time; when the same sync is asked for twice, both get the result of one run. Listing and changing settings keep working meanwhile.
- Pull, push, branch switch and conversion take turns on the same repo; different repos do not wait for each other. A sync does not wait: it neither fetches nor deletes a repo that is just being changed, and the next sync does.
- A service that stops waits a few seconds for what is under way. A pull or push that takes longer goes on without it.
- Your own programs can use the socket as well, and get an event when something in the catalog changes; [docs/api.md](api.md) describes the protocol.

## Discovery and catalog

- **Watch roots**: directories scanned for git repositories. On first run `~/code` and `~/dev` are added if they exist. Manage them with `workpot roots add|list|remove`. Adding a root scans it immediately; removing one prunes the repos under it.
- **Manual registration**: `workpot repo add <path>` registers a worktree or bare repo anywhere on disk. Manual entries stay manual even if a watch root later finds the same path.
- **Excludes**: glob patterns (for example `**/node_modules/**`) skipped during scans, on top of built-in excludes such as `target`. See `workpot excludes list|remove`.
- **Bare repos and linked worktrees** are detected. Descent stops at the first repo found, so nested repos are not cataloged separately.
- **Projects**: checkouts are grouped under a remote-rooted project. The root remote is picked as `upstream`, then `origin`, then the first remote by name; forks and aliases are tracked, and projects whose remotes overlap are merged. Repos with no remote get a `local:` identity.
- **Limits**: `limits.max_watch_roots` (100) and `limits.max_repos` (1000). A sync that would exceed the repo cap aborts before changing the catalog.

### Sync

These all run the same pipeline:

- `workpot sync` (and `workpot sync local` / `workpot sync remote` for one scope; `--prune-local` also deletes clones of deleted repos)
- The [service](#service), every 30 minutes while it runs (`service.full_sync_minutes`)

Remote sources (if any) are indexed first; the service respects `remote_sync_ttl_minutes`, and a sync that you start always lists. Local pipeline: discover watch roots, merge into the catalog and attach projects, optionally `git fetch`, refresh git state in parallel, then persist worktrees and branches. A failure on one repo is counted and logged without aborting the rest. Syncs run one at a time. Details: [docs/sync.md](sync.md).

## Remote catalog

Point Workpot at a GitHub org/user or GitLab group and every repo under it (GitLab subgroups included) is indexed without cloning:

- `workpot remotes add|list|set|remove` manages sources; they live in `config.toml` as `[[remotes]]`. Access goes through your logged-in `gh` / `glab`, so Workpot stores no credentials.
- Indexed repos that are not cloned appear in `workpot list` and `search` as `☁️ … (not cloned)`. `workpot clone` clones one.
- Per source, `clone_policy` chooses what is automatic: `manual`, `on_open` (opening it clones first) or `auto` (everything is cloned on sync). `workpot clone` always works.
- Local clones whose repo disappeared from its host stay. `workpot remotes list` counts them for each source (`removed-upstream=N`). No sync deletes them, unless you start it with `workpot sync --prune-local`. Even then only clones go that are clean and fully pushed, and only when the host answers that the repo does not exist. It [answers the same](sync.md#deleting-clones-of-deleted-repos---prune-local) for a repo that your account may not see.

Details: [docs/sync.md](sync.md#remote-catalog-sync-sync-remote-catalog).

## Git awareness

Per repo, read through libgit2 (no `git` process per repo) and refreshed on sync, for the repos that you work with also in between:

- Current branch
- Dirty or clean
- Ahead and behind counts against the upstream, when one is configured
- Last refresh time

Before each fetch, Workpot checks that every remote has a multi-branch fetch refspec and repairs it if not (typical after a bare conversion). Set `fetch = ""` to turn fetching off.

## Finding a repo

`workpot search` matches fuzzily over name, alias, path, branch, tags and notes, and `workpot list` shows everything. Both print aliases as the display name.

Repos come in four sections: **Pinned**, **Dirty**, **Recent**, then the rest. Pins win over the automatic signals. `max_recent_days` (14) and `min_recent_count` (3) tune the Recent section.

```bash
workpot list              # full list, Pinned > Dirty > Recent > Rest
workpot search "api"      # fuzzy filter, same ordering and row format
workpot open my-repo      # open by name, alias, path key or canonical path
```

`workpot search` treats `#` as plain text; use `workpot tag list <repo>` to inspect tags. It exits 0 even with no matches, so it works in scripts. For more than lines of text, add `--json` to `list`, `search`, `mrs` or `status`; [docs/json-output.md](json-output.md) documents every key.

## Merge requests

`workpot mrs` lists the open merge requests (GitLab) and pull requests (GitHub) that you wrote, are assigned to or are asked to review. It needs no setup: the service polls every host of your repos where `glab` or `gh` is logged in.

```bash
workpot mrs               # what the hosts have told last
workpot mrs --refresh     # ask them now
```

```text
needs you  !31  api      -                4h  ABC-140 Retry failed uploads
ready      !27  api      ABC-123-cache    2h  ABC-123 Add a cache
waiting    #8   website  website          1d  Explain the new flags

from dependency bots:
failing    !29  api      -                3h  Update rust crate serde to v1.0.230
```

- The columns are status, reference, repo, checkout or worktree, time since the last change, and title. In a terminal, long names and titles are cut to fit. In a pipe, nothing is cut.
- Those that need you come first, then `failing`, `ready`, `waiting` and `draft`. Within a status, the latest change comes first. [docs/sync.md](sync.md#status) explains each status. MRs from Renovate and Dependabot have their own section at the end.
- `workpot list` and `search` show the reference and status after a repo that has the branch checked out, such as `(!27 ready)`.
- When a host cannot be reached, for example without the VPN, you see what it told last and how old that is. Without any login, the command tells how to log in. The rules are in [docs/sync.md](sync.md#merge-requests).
- The service finds `gh` and `glab` in `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`, the directory of Linuxbrew, its own `PATH`, and the shims of `mise`, in this order. If yours are somewhere else, link them into `~/.local/bin`.

### Notifications

The service sends a notification to your desktop when

- an MR that you wrote or are assigned to gets the last approval that it needs, unless you gave it yourself,
- the pipeline of such an MR fails, or
- somebody asks you for a review.

It says what happened, with the reference, title and project of the MR. On macOS with `terminal-notifier`, a click on it opens the MR in your browser. For a failed pipeline it opens the pipeline on GitLab and the checks of the pull request on GitHub, and for a summary your list of open MRs on that host. MRs from Renovate and Dependabot never cause one.

- Each change is told once, also when the service restarts. The first answer of a host tells nothing, because nothing in it is news.
- More than three changes in one answer of a host become one summary. So after some days without the VPN, you get one notification and not twenty.
- To turn them off, set `enabled = false` under `[notifications]` in `config.toml`. What happens until you turn them on again is not told later.
- A notification that cannot be shown is not tried again, and neither is one from the moment when the service is killed. `workpot mrs` always has the current state.

**macOS** gets them through [`terminal-notifier`](https://github.com/julienXX/terminal-notifier) if it is installed. Workpot does not install it:

```bash
brew install terminal-notifier
open -n "$(brew --prefix terminal-notifier)/terminal-notifier.app" --args -message test
```

macOS asks once whether to allow its notifications. It may refuse without asking until the app was opened, which the second command does. `terminal-notifier -diagnose` shows whether they are allowed. The service needs no restart. If you do not allow them, `workpot status` says after the next attempt that the notification was not shown.

Without `terminal-notifier`, they go through `osascript`. They then come from "Script Editor", and a click opens that app and not the MR. If you see none, look for Script Editor in System Settings > Notifications and allow its notifications there. macOS may not ask you for that, and Workpot cannot notice that they are blocked.

**Linux** gets them without a link, through `notify-send`, which is in the package `libnotify-bin` on Debian and Ubuntu, and in `libnotify` on most others. On a server without a desktop, `workpot status` says after the first attempt that the notification was not shown. Nothing else is affected, and `enabled = false` stops the attempts.

## Launching

- **Open in your editor** with `workpot open <repo>`. Workpot is not tied to an IDE: any editor works, as long as a command can open a folder with it. The command is the `launch_cmd` template, and `{path}` is replaced with the repo path. It is split into a program and arguments and run directly, not through a shell. The default is Cursor (`cursor --new-window {path}`). Examples:

  ```toml
  launch_cmd = "code --new-window {path}"   # VS Code
  launch_cmd = "zed {path}"                  # Zed
  launch_cmd = "idea {path}"                 # IntelliJ IDEA
  launch_cmd = "open -a \"Sublime Text\" {path}"  # any macOS app, no CLI needed
  ```

- For bare repos, Workpot opens the linked worktree whose branch matches the catalog branch.
- The editor starts from the command, not from the service, so it gets the environment of your shell.
- `workpot open` exits 1 if the repo is not found or the name is ambiguous (with numbered matches), and 2 if the launch fails.

## Organizing repos

| Feature | CLI                                          |
| ------- | -------------------------------------------- |
| Tags    | `workpot tag add\|remove\|list <repo>`       |
| Pin     | `workpot pin <repo>`, `workpot unpin <repo>` |
| Alias   | `workpot alias <repo> [<name>]`              |
| Notes   | `workpot note <repo> [<text>]`               |

`<repo>` is a path, alias or name, as for `workpot open`. An alias has at most 64 characters and a note 500. `workpot alias` and `workpot note` without the last argument clear the alias or note; a new note replaces the old one. Put `--` first when a text looks like an option of the command: `workpot note my-repo -- --help`.

Pinned repos are capped by `max_pinned` (default 5). They are listed in the order in which you pinned them.

## Branches and worktrees

| Action        | CLI                                                                            |
| ------------- | ------------------------------------------------------------------------------ |
| List branches | `workpot branch list <repo>`; `--all` adds the hidden ones                     |
| Hide or show  | `workpot branch hide <repo> <branch>`, `workpot branch unhide <repo> <branch>` |
| Switch branch | `workpot branch switch <repo> <branch>`                                        |
| Pull          | `workpot pull <repo> [--branch <branch>]`                                      |
| Push          | `workpot push <repo> [--branch <branch>]`                                      |

**Switch** also takes a branch that only exists on `origin`, and creates a local one that tracks it. For a bare repo it switches the worktree that Workpot opens, and prints which one that is. It never forces and never stashes. It refuses, and changes nothing, when

- tracked files have uncommitted changes, staged or not
- a merge, rebase or similar has not ended
- HEAD is detached and has commits that are on no branch or tag
- an untracked or ignored file, or the folder of a submodule, is in the way of a file of the other branch
- another worktree has the branch checked out

Submodules stay as they are; run `git submodule update` when you want them to follow.

**Pull and push** run `pull_cmd` and `push_cmd` (defaults `git -C {path} pull origin {branch}` and `... push origin {branch}`), print what git says, and then refresh the git state. They are separate from catalog sync. Without `--branch` they take the current branch.

- A branch can be pulled only where it is checked out, in the repo or one of its worktrees. Elsewhere git would merge it into another branch.
- When both sides have new commits, a push is rejected. A pull does what your git configuration says (`pull.rebase`, `pull.ff`) and fails when that says nothing. After a conflict, the merge or rebase waits in the repo for you, as after `git pull`.
- A push creates the branch on the remote when it is not there yet, and git says so. No upstream is needed or set. A pull of a branch that the remote does not have fails.
- Workpot adds no option to force, but your git configuration still counts: a `remote.<name>.push` that begins with `+` forces a push, and one that names another branch redirects it.
- Like `git pull`, a pull replaces an ignored file, such as `.env`, when the other side has added one with that name. **Switch** does not.
- Passwords and tokens in URLs show as `***` in the output and the log.

## Bare / worktree conversion

Convert a repo between a normal checkout and a bare repo plus linked worktree layout, keeping git remotes:

```bash
workpot repo convert <path> --to bare --dry-run   # preview paths and preflight
workpot repo convert <path> --to bare
workpot repo convert <path> --to local
```

A preflight gate blocks the conversion on dirty worktrees, unborn or detached HEAD, local branches with no upstream or unpushed commits, stashes, and (when `delete_original` is on) untracked files. The original directory is renamed to `<name>.temp` and kept unless `migration.delete_original = true`, so an interrupted run is recoverable. Target paths come from the `bare_repo_template` and `worktree_template` settings.

Full rules and recovery steps are in [SETTINGS.md](../SETTINGS.md).

## Configuration

- Config: `~/.config/workpot/config.toml`, created on first run. `workpot settings init` writes a commented default; `workpot settings --add-comments` backfills comments into an existing file.
- Database: `workpot.db` in `~/Library/Application Support/workpot` on macOS and in `~/.local/share/workpot` on Linux. `workpot db reset` deletes it; a running service then starts a new, empty one.
- `workpot paths` prints the resolved locations.
- Logging uses `RUST_LOG`, for example `RUST_LOG=workpot_core=debug`. It takes effect in the service, so stop a running one first; the output is in `service.log`.

## Not yet available

Not implemented:

- Configurable recipes (shell steps, multi-step workflows)
- Providers other than GitHub and GitLab
- Cross-repo content search; search is metadata-only
- Intel Macs, Linux on ARM, and Windows
