[![CI](https://github.com/rubenlr/workpot/actions/workflows/ci.yml/badge.svg)](https://github.com/rubenlr/workpot/actions/workflows/ci.yml)
[![Quality gate status](https://sonarcloud.io/api/project_badges/measure?project=workpot&metric=alert_status)](https://sonarcloud.io/summary/new_code?id=workpot)

# Workpot

Workpot is a local service and a command line tool for engineers who juggle many git repositories. It keeps a catalog of your repos and their git state, and opens the right one in your editor in seconds. It runs on macOS and Linux.

- **Find fast**: fuzzy search over name, alias, path, branch, tags and notes. Repos are ordered Pinned, Dirty, Recent, then the rest.
- **See git state first**: branch, dirty or clean, and ahead and behind for every repo, so you know where your uncommitted work is before you switch.
- **Stay in sync**: the service follows the repos that you work with, and scans your watch roots every 30 minutes. Bare repos and linked worktrees are included.
- **Index remotes**: every repo of a GitHub organisation or GitLab group is in the list, and is cloned when you want it.
- **Follow your merge requests**: open merge requests from GitLab and pull requests from GitHub in one list, those that need you first, each with the worktree that has its branch. A desktop notification tells you about approvals, failed pipelines and review requests.
- **Act from the terminal**: open, pull, push, switch branches, tag, pin, write notes, and convert between a normal checkout and a bare repo with worktrees.
- **Build on it**: `--json` output for scripts, and a socket with change events for your own programs.
- **Local only**: SQLite and a TOML config on your disk. No accounts, no cloud. Only `git` and your own `gh` and `glab` use the network.

```bash
brew install rubenlr/workpot/workpot
brew services start workpot

workpot roots add ~/code   # scan a directory for repos
workpot search api         # fuzzy-find a repo
workpot open my-api        # open it in your editor (Cursor by default)
workpot mrs                # your open merge requests, those that need you first
workpot status             # service, syncs, dirty repos and problems at a glance
```

[INSTALL.md](INSTALL.md) has the requirements, and the steps to switch from the old menu-bar app.

Cursor is the default editor. Set `launch_cmd` in `config.toml` to use VS Code, Zed, JetBrains, Sublime Text, or anything else that can open a folder from a command; see [SETTINGS.md](SETTINGS.md#launch-settings).

Built with Rust, `git2` and SQLite.

The repository also has git commands that work without Workpot. `git leftovers` lists your local branches, says which are finished, and deletes those when you ask. `git base` shows which branches yours is built on. `git catchup` updates the current branch and merges those into it, or rebases it onto its base; with `--all` it does so for every open branch. Install them with `brew install rubenlr/workpot/workpot-git`; see [docs/git-commands.md](docs/git-commands.md).

## Documentation

| Doc                                        | What's in it                                              |
| ------------------------------------------ | --------------------------------------------------------- |
| [INSTALL.md](INSTALL.md)                   | Install, upgrade, uninstall, troubleshooting              |
| [docs/FEATURES.md](docs/FEATURES.md)       | What the service and the CLI do                           |
| [SETTINGS.md](SETTINGS.md)                 | Every `config.toml` key                                   |
| [docs/sync.md](docs/sync.md)               | How catalog sync, remote sources, fetch and projects work |
| [docs/json-output.md](docs/json-output.md) | What `--json` prints, for scripts                         |
| [docs/api.md](docs/api.md)                 | The socket of the service, for your own programs          |
| [docs/git-commands.md](docs/git-commands.md) | The git commands, such as `git leftovers`                 |
| [CONTRIBUTING.md](CONTRIBUTING.md)         | Dev setup, checks and pull requests                       |
| [docs/releasing.md](docs/releasing.md)     | How a release is made                                     |
| [CHANGELOG.md](CHANGELOG.md)               | Release history                                           |
