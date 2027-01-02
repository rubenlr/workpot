# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [v0.2.16](https://github.com/rubenlr/workpot/compare/v0.2.15...v0.2.16) - 2027-01-02

- chore(deps): bump jdx/mise-action from 5.7.0 to 5.8.0 in the actions group across 1 directory by @dependabot[bot] in https://github.com/rubenlr/workpot/pull/205

## [v0.2.15](https://github.com/rubenlr/workpot/compare/v0.2.14...v0.2.15) - 2026-12-30

- feat: open the merge request or pipeline from a macOS notification by @rubenlr in https://github.com/rubenlr/workpot/pull/203

## [v0.2.14](https://github.com/rubenlr/workpot/compare/v0.2.13...v0.2.14) - 2026-12-29

- feat: catch up all open branches with git catchup --all by @rubenlr in https://github.com/rubenlr/workpot/pull/201

## [v0.2.13](https://github.com/rubenlr/workpot/compare/v0.2.12...v0.2.13) - 2026-12-28

- feat: rebase a branch onto its base with git catchup --rebase by @rubenlr in https://github.com/rubenlr/workpot/pull/199

## [v0.2.12](https://github.com/rubenlr/workpot/compare/v0.2.11...v0.2.12) - 2026-12-28

- feat: update the current branch with git catchup by @rubenlr in https://github.com/rubenlr/workpot/pull/197

## [v0.2.11](https://github.com/rubenlr/workpot/compare/v0.2.10...v0.2.11) - 2026-12-28

- feat: show the bases of a branch with git base by @rubenlr in https://github.com/rubenlr/workpot/pull/195

## [v0.2.10](https://github.com/rubenlr/workpot/compare/v0.2.9...v0.2.10) - 2026-12-28

- feat: find the bases of a branch in the workpot-git library by @rubenlr in https://github.com/rubenlr/workpot/pull/193

## [v0.2.9](https://github.com/rubenlr/workpot/compare/v0.2.8...v0.2.9) - 2026-12-27

- feat: install the git commands with their own Homebrew formula by @rubenlr in https://github.com/rubenlr/workpot/pull/191

## [v0.2.8](https://github.com/rubenlr/workpot/compare/v0.2.7...v0.2.8) - 2026-12-27

- feat: delete finished branches with git leftovers --delete by @rubenlr in https://github.com/rubenlr/workpot/pull/189

## [v0.2.7](https://github.com/rubenlr/workpot/compare/v0.2.6...v0.2.7) - 2026-12-27

- feat: find branches that landed by squash or rebase with git leftovers by @rubenlr in https://github.com/rubenlr/workpot/pull/187

## [v0.2.6](https://github.com/rubenlr/workpot/compare/v0.2.5...v0.2.6) - 2026-12-27

- feat: list local branches with git leftovers by @rubenlr in https://github.com/rubenlr/workpot/pull/185

## [v0.2.5](https://github.com/rubenlr/workpot/compare/v0.2.4...v0.2.5) - 2026-12-27

- refactor: move the command runner into the new library workpot-git by @rubenlr in https://github.com/rubenlr/workpot/pull/183

## [v0.2.4](https://github.com/rubenlr/workpot/compare/v0.2.3...v0.2.4) - 2026-12-26

- chore: remove GSD planning files and project skills by @rubenlr in https://github.com/rubenlr/workpot/pull/181

## [v0.2.3](https://github.com/rubenlr/workpot/compare/v0.2.2...v0.2.3) - 2026-12-26

- ci: release every merge to master without manual approval by @rubenlr in https://github.com/rubenlr/workpot/pull/179

## [v0.2.2](https://github.com/rubenlr/workpot/compare/v0.2.1...v0.2.2) - 2026-12-26

- chore(deps): bump SonarSource/sonarqube-scan-action from 8.5.1 to 9.0.0 in the actions-major group across 1 directory by @dependabot[bot] in https://github.com/rubenlr/workpot/pull/163
- chore(deps): bump Swatinem/rust-cache from 2.9.1 to 2.9.3 in /.github/actions/rust-cache in the actions group across 1 directory by @dependabot[bot] in https://github.com/rubenlr/workpot/pull/162

## [v0.2.1](https://github.com/rubenlr/workpot/compare/v0.2.0...v0.2.1) - 2026-12-26

- feat: show own MRs that wait for a rebase or a pipeline start as needs you by @rubenlr in https://github.com/rubenlr/workpot/pull/175
- ci: release with tagpr instead of our own version scripts by @rubenlr in https://github.com/rubenlr/workpot/pull/176

## [0.2.0] - 2026-12-26

Workpot now follows your merge requests on GitLab and pull requests on GitHub, both called MR here. `workpot mrs` lists them, and the service tells you on your desktop when something happens to them.

### Upgrade from 0.1.0

```bash
brew upgrade workpot
brew services restart workpot
```

If you do not use `brew services`, run `workpot serve --stop` instead of the second command. Until then, the old service keeps running, and `workpot mrs` fails with a hint to restart it.

The first start of 0.2.0 changes the catalog (from version 3 to 6) and keeps your repos, tags, pins, notes and aliases. **0.1.0 cannot open the catalog after that.**

Coming from 0.0.9 or older? Follow [these steps](https://github.com/rubenlr/workpot/blob/v0.2.0/INSTALL.md#switch-from-the-menu-bar-app-009-or-older) instead, and read the [notes of 0.1.0](https://github.com/rubenlr/workpot/releases/tag/v0.1.0).

### Workpot now contacts your hosts by itself

Every 90 seconds, the service asks each host of a repo in your catalog, or of a `[[remotes]]` source, for your open MRs, if you are logged in there with `gh` or `glab`. It needs no setup and only reads. To turn it off, add this to `config.toml`, also before the upgrade:

```toml
[merge_requests]
poll_seconds = 0
```

### Added

- **`workpot mrs`** — the open MRs that you wrote, are assigned to or are asked to review, those that need you first. Each has one status (`needs you`, `failing`, `ready`, `waiting` or `draft`) and the checkout or worktree that has its branch. MRs from Renovate and Dependabot have a section of their own. `--refresh` asks the hosts at once, and `--json` is for scripts. It needs a login: `glab auth login --hostname <host>` or `gh auth login`.
- **Offline** — when a host cannot be reached, `workpot mrs` shows what it told last and how old that is, and still exits with 0. The service then waits longer before it asks that host again, up to 15 minutes.
- **MRs in other commands** — `workpot list` and `search` show them after a repo that has the branch checked out, such as `(!27 ready)`, and `workpot status` shows when each host last answered. With `--json`, the new keys are `merge_requests` for each repo, and `merge_request_hosts` and `notifications` in `status`.
- **Desktop notifications** — when an MR of yours gets the last approval that it needs, when its pipeline fails, and when somebody asks for your review. More than three from one answer of a host become one, and MRs from Renovate and Dependabot never cause any. On macOS they come from "Script Editor": if you see none, allow its notifications in System Settings > Notifications. Linux needs `notify-send`. `workpot status` says when the last one could not be shown, but cannot tell when macOS blocks them.
- **Settings** — `poll_seconds` under `[merge_requests]` (30 to 3600, 0 turns polling off), and `enabled = false` under `[notifications]` turns notifications off. Both count within seconds, without a restart.
- **API** — the methods `mrs.list` and `mrs.refresh`, and the event `mr.changed`. The protocol number is still 1. See [docs/api.md](https://github.com/rubenlr/workpot/blob/v0.2.0/docs/api.md).

### Changed

- **`gh` and `glab` are found in more places** — Linuxbrew and the shims of `mise` as well, also when the service has a short `PATH`.
- **No telemetry from `gh` and `glab`** when Workpot runs them.

### Fixed

- **`--prune-local` could delete the clone of a repo that still exists.** When `glab` got a 404 while it renewed its login, and its next request worked, Workpot took the 404 as "the repo does not exist". If the repo was also missing from the list of its group, `workpot sync --prune-local` or `workpot sync remote --prune-local` could delete a clean, fully pushed clone, with the files in it that git ignores. Such a 404 now keeps the clone.
- **A missing connection or a rate limit** is reported as such. A proxy that wants a login, and the rate limit of GitHub, were reported as a missing login before.

### Security

- **Passwords and tokens in error messages of `gh` and `glab`** are replaced with `***` where Workpot recognises them. Before, a failed sync of a remote source could write them unchanged to the log and to the catalog, and `workpot sync` printed them. The upgrade does not remove old messages: if you find a token in one, revoke it.

## [0.1.0] - 2026-12-26

Workpot is now a local service with the `workpot` command as its client, on macOS and Linux. The tray app is gone.

**Coming from 0.0.9 or older?** `brew upgrade` does not make this switch. Quit the app, then run:

```bash
brew uninstall --cask workpot
brew install rubenlr/workpot/workpot
brew services start workpot
```

**Do not add `--zap` to the uninstall command:** it deletes your catalog and settings. Without it, settings carry over, and so do the repos, tags, pins and notes of 0.0.8 and 0.0.9. The first start upgrades the catalog, and 0.0.9 cannot open it after that. A catalog of 0.0.7 or older is saved as `workpot.db.pre-migration-v<N>.bak` and starts empty; run `workpot sync` to fill it. [INSTALL.md](https://github.com/rubenlr/workpot/blob/v0.1.0/INSTALL.md#switch-from-the-menu-bar-app-009-or-older) has the details.

### Removed

- **Tray app** — 0.0.9 was the last version with it. Most of what only the tray could do is a command now (see Added). Reordering pins, opening a repo in Finder and the icon for repos that stay dirty have no replacement. Pins keep the order that they have.
- **`prune_removed`** — no sync deletes clones by itself any more. The setting has no effect, `--prune-removed` is gone from `workpot remotes add` and `workpot remotes set`, and `prune=` from the lines of `workpot remotes list`. Use `--prune-local` instead (see Added).
- **Homebrew cask** — a formula replaces it.
- **Settings without effect** — `max_visible_rows`, `stale_dirty_days`, and in `[migration]` the keys `allow_conversion_to_bare_repo`, `allow_conversion_to_local_repo` and `default_repo_layout`. A `config.toml` that has them still loads; the first two must still be in their old range.

### Added

- **Service** — `workpot serve` owns the catalog and answers on a Unix socket that only you can open. The first command that needs it starts it, and it then runs until you stop it with `workpot serve --stop`. `brew services` can start it at login and after a crash; then stop it with `brew services stop workpot`.
- **Background sync** — a commit or a branch switch in a repo that is pinned or was opened in the last 14 days shows up within seconds, an edited file within about a minute. Every 30 minutes the service runs a full sync, which fetches all repos and clones for sources with `clone_policy = "auto"`. The new `[service]` settings change this; `full_sync_minutes = 0` turns the full sync off.
- **`workpot status`** — whether the service runs, the last syncs, how many repos are dirty, ahead or behind, and problems such as a failed sync.
- **`--json`** for `list`, `search` and `status`. [docs/json-output.md](https://github.com/rubenlr/workpot/blob/v0.1.0/docs/json-output.md) describes every key.
- **Actions that only the tray had** — `workpot pin`, `unpin`, `alias`, `note`, `pull`, `push`, and `workpot branch list|hide|unhide|switch`. A branch switch never forces: it refuses while tracked files have uncommitted changes, or when other work could be lost.
- **`--prune-local`** for `workpot sync` and `workpot sync remote` — deletes the clones of your remote sources whose repo was deleted on its host, in that run only. It keeps every clone that is not clean and fully pushed, and lists what it deletes and keeps. A host that cannot be reached deletes nothing. Files that git ignores, such as `.env`, go with the clone, and a repo that your account may no longer see counts as deleted.
- **Linux** — binaries for x86_64 with glibc 2.39 or newer, beside the ones for macOS on Apple silicon.
- **API with events** for your own programs, described in [docs/api.md](https://github.com/rubenlr/workpot/blob/v0.1.0/docs/api.md).

### Changed

- **Edits of `config.toml` count within seconds**, without a restart. While the file is invalid, the last valid settings stay in use and `workpot status` says why. When you remove a watch root there, the next sync drops its repos from the catalog, with their tags, pins and notes.
- **Git runs without a terminal** — a fetch, clone, pull or push cannot ask for a password or passphrase and fails instead. Use an SSH agent or a credential helper.
- **`git`, `gh` and `glab` run with the environment of the service**, not of your shell. A `PATH`, `SSH_AUTH_SOCK` or `GH_TOKEN` from a shell profile does not reach a service that `brew services` runs. A service that a command has started keeps the environment of that command. [docs/FEATURES.md](https://github.com/rubenlr/workpot/blob/v0.1.0/docs/FEATURES.md#service) has the details. `workpot open` still starts the editor with the environment of your shell.
- **Ctrl-C ends the command**, not a sync or clone that the service has begun. Only with `--prune-local`, no further clones are deleted.
- **Log messages** go to the log of the service, no longer to the terminal: `service.log` beside the catalog, or `$(brew --prefix)/var/log/workpot.log` with `brew services`. Syncs still print skipped folders and failed fetches as `warning:` lines. `RUST_LOG` counts for the service, not for a single command.
- **The default `fetch` command** has `--no-write-fetch-head` now, which needs git 2.29. If your `config.toml` has a `fetch` line, and 0.0.9 wrote one into every new file, add the option there. Without it, each background sync overwrites `FETCH_HEAD` in your repos.
- **After `brew upgrade`**, run `brew services restart workpot`, or the old version keeps running.

### Fixed

- **Linked worktrees outside the watch roots** no longer leave the catalog, with their tags and notes, on every second sync.
- **Repos on a volume that is not mounted** stay in the catalog when their watch root is missing.

### Security

- **zlib 1.4 is built into the binaries**, whatever version the system has. It has the fix for RUSTSEC-2026-0544, a heap buffer overflow in functions that Workpot does not use.

## [0.0.9] - 2026-12-24

### Fixed

- **Tray clicks on macOS 27** — left-click opens the panel, right-click opens the menu, and clicking the icon while the panel is open closes it.
- **Old or damaged catalogs** — Workpot now rebuilds a catalog it cannot migrate instead of refusing to start. It first saves a copy as `workpot.db.pre-migration-v<N>.bak`; run `workpot sync` afterwards to fill the new catalog. A catalog written by a newer version is left alone, and Workpot still refuses to start on it.

### Changed

- **Last tray release** — 0.0.9 is the last version with the tray app. From 0.1.0 on, Workpot is a background service with a CLI.
- **Deps** — tauri 2.11.6, `clap` 4.6.7, `log` 0.4.35, `toml_edit` 0.25.15, `window-vibrancy` 0.8.1, svelte 5.57.3, plus updates to frontend tooling and CI actions.

## [0.0.8] - 2026-11-05

### Added

- **Remote catalog** — index every repo under a GitHub org/user or GitLab group (subgroups included) without cloning, via the logged-in `gh` / `glab` CLIs. New `[[remotes]]` config, `workpot remotes add|list|set|remove`, `workpot sync remote`, and `workpot clone`.
- Per-source `clone_policy` (`manual`, `on_open`, `auto`) and safe-only `prune_removed`; the tray **Clone** button and `workpot clone` work under every policy.
- Tray **Not cloned** section, Clone button, remote detail pane, and a "removed upstream" flag; `workpot list` / `search` mark not-cloned repos with `☁️`.
- Schema migration `002_remote_catalog` (`remote_repos`, `remote_sync_runs`).

## [0.0.7] - 2026-08-01

Corrected re-release of the sync work after the broken 0.0.6 merge. Use this instead of 0.0.6.

- **Sync rename** — `workpot index` → `workpot sync` (CLI, tray IPC, docs, settings); local catalog sync is an explicit operator/tray action (`sync local` / tray **Sync**)
- **Sync scopes + fetch** — sync scopes plus a `fetch` step before git-state refresh so tray/full sync can update remotes, not only rescan local paths (`Config.fetch`, default `git -C {path} fetch`; empty disables)
- **Indexer internals + docs** — rename to `local_catalog_sync` (audit table migration); operator docs in [docs/sync.md](docs/sync.md) and SETTINGS Discovery
- **CI / release** — fold PR smoke into `release.yml`, assert smoke artifact contract in dry_run; stylelint-safe Svelte style directives for dynamic CSS
- **Deps** — `clap` 4.6.4, `window-vibrancy` 0.8.0, `toml` 1.1.4; eslint 10.8, eslint-plugin-svelte 3.22, globals 17.7, jsdom 30.0.1, prettier 3.9.6, storybook 10.5.5, stylelint 17.14.1, svelte 5.56.8

## [0.0.6] - 2026-08-01

Broken release — accidental squash of #52 landed on `master` as commit `test` and was reverted (#59). Tag/artifacts are not the intended sync build; superseded by 0.0.7.

- Do not install or ship from `v0.0.6`; use `v0.0.7` instead

## [0.0.5] - 2026-07-21

Repo conversion remotes, hidden branches, list context menu, and dependency maintenance.

- **Convert remotes** — bare ↔ local conversion snapshots and re-applies git remotes; partial-failure cleanup on remote reconcile errors
- **Hidden branches** — per-repo hide/show in the detail pane (filtered by default; Show all / Show less)
- **Repo context menu** — right-click list row for Pin, Add/Remove tag, and Convert (with volatile preflight block reason)
- **Deps** — tauri 2.11.5, `window-vibrancy` 0.7, `anyhow` 1.0.103, `log` 0.4.33, `env_logger` 0.11.11; Storybook/Vitest addon 10.4.6, svelte-check 4.7, testing-library/svelte 5.4, playwright 1.61.1; CI `taiki-e/install-action` 2.82.7; cookie constraint / lockfile hygiene for vulnerability cleanup

## [0.0.4] - 2026-06-17

Maintenance release: grouped dependency updates across Rust, frontend tooling, and CI.

- **Tauri** — tauri 2.11.3, tauri-build 2.6.3, `@tauri-apps/api` 2.11.1
- **Rust** — `toml_edit` 0.25, `window-vibrancy` 0.6
- **Frontend** — TypeScript 6.0, `@tailwindcss/vite` 4.3.1, prettier-plugin-svelte 4.1, prettier-plugin-tailwindcss 0.8
- **CI** — actions/checkout v6, upload-artifact v7, download-artifact v8

## [0.0.3] - 2026-06-15

Tray detail UX, branch operations, and bare↔normal repo migration.

- Tray UI refresh: repo detail components, unified error banner, and panel height sync with the webview
- Branch checkout and sync from the tray detail pane (switch branch, pull/push against upstream when configured)
- Migrate repositories between normal checkout and bare+worktree layouts via `workpot repo convert` and tray settings
- Branch list with presence indicators (checkout, worktree, remote-only) and improved git state refresh
- Tag autocomplete and repo list mouse/keyboard interaction polish
- `SETTINGS.md` reference for user-facing config, including migration templates
- Storybook build recipes (`just sbook`) for isolated tray component development

## [0.0.2] - 2026-06-09

Maintenance release: tray error handling cleanup and release pipeline fixes for Homebrew distribution.

- Simplified tray list error handling — repo load failures surface via `setListError` instead of split error paths
- Added `clean:all` npm script for full frontend artifact and lockfile cleanup
- Version sync validates pnpm manifests only (dropped stale `package-lock.json` checks)

## [0.0.1] - 2026-05-31

First public preview: local-only repo index, git-aware menu bar finder, and Cursor launch on macOS.

### Added

- **Core & privacy** — Shared Rust core (`workpot-core`) with SQLite migrations, TOML config under standard macOS app data paths, and lazy first-run bootstrap (default watch roots `~/code` and `~/dev`); all indexing and metadata stay on disk with no accounts or network calls for core use
- **Repository discovery** — Watch roots with `workpot roots add|list|remove`, full rescan via `workpot index`, manual `workpot repo add|list|remove`, path excludes (`workpot excludes`), built-in discovery excludes, bare-repo and linked worktree detection, transactional index merge with run history and configurable caps
- **Git state** — Per-repo branch, dirty/clean, ahead/behind vs upstream (when configured), and last-refresh timestamps via libgit2; background refresh in the tray without blocking the panel; CLI shows git summary on `workpot repo list` and index runs
- **Menu bar tray (Tauri 2)** — macOS tray icon opens a prioritized repo finder: real-time fuzzy filter (name, path, branch, tags, notes), keyboard navigation, four-section ordering (pinned → dirty → recent → rest), detail pane with branch picker, and tray context menu (refresh index, preferences, about, quit)
- **Cursor launch** — Open selected repo in Cursor from Enter, double-click, or tray actions; configurable `launch_cmd`; visible error banner when launch fails
- **Organization** — Tags (`workpot tag add|remove|list` and tray UI with `#` autocomplete), pin/unpin with drag-to-reorder among pinned repos, free-text notes searchable from the filter bar, and ranking signals (pinned, dirty, recently opened) with manual overrides winning
- **CLI** — `workpot paths`, `workpot index`, and subcommands for repos, roots, excludes, and tags
- **CI & releases** — GitHub Actions CI (Rust + frontend), SonarCloud, PR release-check for `version` + changelog, and macOS tarball artifacts (`aarch64` and `x86_64`) published on version bump to `master`

### Fixed

- Index run records error status when a full index fails instead of leaving a stale success row
- Manual repo add resolves `git_common_dir` correctly for linked worktrees
- Watch-root prune treats missing paths as not under the root; rejects config with more than `max_watch_roots`
- Bare and worktree paths canonicalized consistently during discovery
- Unified CLI message when the repository index cap is exceeded

[0.1.0]: https://github.com/rubenlr/workpot/releases/tag/v0.1.0
[0.0.9]: https://github.com/rubenlr/workpot/releases/tag/v0.0.9
[0.0.8]: https://github.com/rubenlr/workpot/releases/tag/v0.0.8
[0.0.7]: https://github.com/rubenlr/workpot/releases/tag/v0.0.7
[0.0.6]: https://github.com/rubenlr/workpot/releases/tag/v0.0.6
[0.0.5]: https://github.com/rubenlr/workpot/releases/tag/v0.0.5
[0.0.4]: https://github.com/rubenlr/workpot/releases/tag/v0.0.4
[0.0.3]: https://github.com/rubenlr/workpot/releases/tag/v0.0.3
[0.0.2]: https://github.com/rubenlr/workpot/releases/tag/v0.0.2
[0.0.1]: https://github.com/rubenlr/workpot/releases/tag/v0.0.1
