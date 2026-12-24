# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Planned

- 0.1.0: a headless local service (`workpot serve`) with the CLI as its client, on macOS and Linux, installed through a Homebrew formula. The tray app goes away. See [the plan](docs/plans/2026-12-24-feat-headless-core.md).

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

[0.0.9]: https://github.com/rubenlr/workpot/releases/tag/v0.0.9
[0.0.8]: https://github.com/rubenlr/workpot/releases/tag/v0.0.8
[0.0.7]: https://github.com/rubenlr/workpot/releases/tag/v0.0.7
[0.0.6]: https://github.com/rubenlr/workpot/releases/tag/v0.0.6
[0.0.5]: https://github.com/rubenlr/workpot/releases/tag/v0.0.5
[0.0.4]: https://github.com/rubenlr/workpot/releases/tag/v0.0.4
[0.0.3]: https://github.com/rubenlr/workpot/releases/tag/v0.0.3
[0.0.2]: https://github.com/rubenlr/workpot/releases/tag/v0.0.2
[0.0.1]: https://github.com/rubenlr/workpot/releases/tag/v0.0.1
[Unreleased]: https://github.com/rubenlr/workpot/compare/v0.0.9...HEAD
