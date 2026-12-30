# Install Workpot

Workpot is a local service and the `workpot` command. Homebrew installs both as one binary.

The [git commands](docs/git-commands.md), such as `git leftovers`, are a formula of their own, `workpot-git`. Each of the two works without the other.

## Requirements

| System                 | Needs                                                                                             |
| ---------------------- | ------------------------------------------------------------------------------------------------- |
| macOS on Apple silicon | A macOS version that Homebrew supports. There is no build for Intel Macs.                         |
| Linux on x86_64        | glibc 2.39 or newer, for example Ubuntu 24.04, Debian 13 or Fedora 40. There is no build for ARM. |

`ldd --version` prints your glibc version. The binaries link to nothing outside glibc and libgcc; OpenSSL and zlib are not needed. Workpot runs `git`, and `gh` or `glab` for remote sources and merge requests, so these must be installed. The git commands need git 2.39 or newer: from macOS 14 on the one of the Command Line Tools does, and on Linux Homebrew installs its own with `workpot-git`.

## Install

```bash
brew install rubenlr/workpot/workpot
brew services start workpot
```

The second command keeps the service running and starts it again at login. You can leave it out: then the first `workpot` command that needs the service starts one, which runs until you stop it or the computer shuts down.

If such a service is already running, the one from Homebrew waits for it to end. Hand over with `workpot serve --stop`. `workpot status` shows what is running.

For merge requests and remote sources, log in to your hosts with `glab auth login --hostname <host>` or `gh auth login`. The service then asks these hosts for your open merge requests every 90 seconds, and shows [notifications](docs/FEATURES.md#notifications) about them. On macOS you may have to allow these first, and a click on one opens the merge request only with [`terminal-notifier`](docs/FEATURES.md#notifications). Both can be [turned off](SETTINGS.md#merge-request-settings).

The service writes to `$(brew --prefix)/var/log/workpot.log`. Its `PATH` holds the Homebrew and system directories only, not the ones from your shell profile; see [docs/FEATURES.md](docs/FEATURES.md#service) for what that means for git hooks.

## Git commands

```bash
brew install rubenlr/workpot/workpot-git
git leftovers
```

This installs the commands with their man pages, so that `git leftovers --help` works. There is no service, and Workpot is not installed. If you have installed them with `cargo install` before, remove that copy with `cargo uninstall workpot-git-cli`: it can come first in your `PATH`.

```bash
brew upgrade workpot-git
brew uninstall workpot-git
```

## Switch from the menu-bar app (0.0.9 or older)

The app was a Homebrew cask, and `brew upgrade` does not replace a cask by a formula. Switch by hand, once:

1. Quit the app: right-click its icon and choose **Quit Workpot**.
2. Remove the cask, then install the formula:

   ```bash
   brew uninstall --cask workpot
   brew install rubenlr/workpot/workpot
   brew services start workpot
   ```

**Do not add `--zap` to the uninstall command.** It deletes your catalog and settings. Without it they stay where they are, and the new version goes on with them. Only a catalog from 0.0.7 or older starts empty: the service saves it as `workpot.db.pre-migration-v<N>.bak`, and `workpot sync` fills the new one.

## Upgrade

```bash
brew upgrade workpot
brew services restart workpot
```

`brew upgrade` replaces the binary but does not restart the service, so the old version keeps running until the second command. If you do not use `brew services`, run `workpot serve --stop` instead; the next command starts the new version.

The first start of a new version can change the catalog. It keeps your data, but an older version may refuse to open the catalog after that. The [changelog](CHANGELOG.md) says when this is so.

## Stop

```bash
brew services stop workpot
```

Use this rather than `workpot serve --stop` for a service that Homebrew has started: macOS starts it again within seconds, and Linux does not until the next login. After `brew services stop`, a `workpot` command that needs a service still starts its own.

## Uninstall

```bash
brew services stop workpot
workpot serve --stop
brew uninstall workpot
brew untap rubenlr/workpot
```

`brew untap` refuses while `workpot-git` is installed; leave that line out if you keep the git commands.

This keeps your catalog and settings. To delete them as well:

```bash
# macOS
rm -rf ~/Library/Application\ Support/workpot ~/.config/workpot
# Linux
rm -rf ~/.local/share/workpot ~/.config/workpot
```

## Troubleshooting

**`workpot` not found after install:** check that `$(brew --prefix)/bin` is on your `PATH`:

```bash
echo $PATH | tr ':' '\n' | grep "$(brew --prefix)/bin"
```

If it is missing, add it to your shell profile (for example `~/.zshrc`):

```bash
export PATH="$(brew --prefix)/bin:$PATH"
```

**An older `workpot` runs instead:** `which -a workpot` lists all of them. The first versions came with an install script that put files outside Homebrew. Remove them if they are there:

```bash
rm -f ~/.local/bin/workpot /usr/local/bin/workpot
```

**`version 'GLIBC_2.39' not found` on Linux:** your distribution is too old for the binary. Build it yourself with `cargo build --release -p workpot-cli`, or the git commands with `cargo install --path crates/workpot-git-cli`.
