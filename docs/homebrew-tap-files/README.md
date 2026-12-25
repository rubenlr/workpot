# homebrew-workpot

Homebrew tap for [Workpot](https://github.com/rubenlr/workpot): a local service and CLI that keep track of your git repositories. For macOS on Apple silicon and Linux on x86_64.

The release workflow of the main repository writes the files here. Change them there, in `docs/homebrew-tap-files`.

## Install

```sh
brew install rubenlr/workpot/workpot
brew services start workpot
```

If you still have the tray app (0.0.9 or older), quit it and run `brew uninstall --cask workpot` first. Do not add `--zap`: that deletes your catalog and settings.

## Upgrade

```sh
brew upgrade workpot
brew services restart workpot
```

## Uninstall

```sh
brew services stop workpot
workpot serve --stop
brew uninstall workpot
```

More in [INSTALL.md](https://github.com/rubenlr/workpot/blob/master/INSTALL.md).
