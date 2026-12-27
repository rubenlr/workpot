# Distribution strategy

## Decision: Homebrew formula with a service (from 0.1.0)

`brew install rubenlr/workpot/workpot` installs one binary, `workpot`, from a tarball on the GitHub release. `brew services` runs `workpot serve` in the background. The formula replaces the cask, because there is no app to install any more, and it works on Linux as well.

- **D-16:** The tap has a **formula**, `Formula/workpot.rb`, and no cask. It installs the released binary; nothing is compiled on the user's machine. Replaces D-04, D-05, D-06 and D-10.
- **D-17:** Two targets: `aarch64-apple-darwin` and `x86_64-unknown-linux-gnu`. On other machines `brew install` stops with the architecture that is needed. ARM Linux follows when somebody needs it.
- **D-18:** One tarball and one `.sha256` file per target, named `workpot-<version>-<target>.tar.gz`, with `workpot` and `LICENSE` inside. Replaces D-07.
- **D-19:** The `tap-update` job writes the whole formula from the template in `docs/homebrew-tap-files` instead of patching two lines, and commits it together with the tap's `README.md` and the removal of the cask. The logic is in `scripts/update-homebrew-tap.sh`, so that tests and the smoke build run it before a release does. The checksums come from the published files. Replaces the patching in D-02.
- **D-20:** No code signing or notarisation, as before (D-08). Homebrew sets the quarantine attribute on casks only, so a formula needs no workaround like D-10. On Apple silicon the linker signs the binary ad hoc, which is all that macOS asks for.
- **D-21:** The Linux binary is built on Ubuntu 24.04 and needs glibc 2.39 or newer. That is also the oldest version on which Homebrew gives full support. Ubuntu 22.04 would allow glibc 2.35, but GitHub ends its runner image on 17 April 2027. zlib is linked in, and OpenSSL is not used. `scripts/check-release-binary.sh` fails the build when a runner image changes any of this.
- **D-22:** The switch from the cask is done by hand; [INSTALL.md](../INSTALL.md#switch-from-the-menu-bar-app-009-or-older) describes it. See below why there is no `tap_migrations.json`.
- **D-23:** `keep_alive true` in the service block. A second `workpot serve` waits for the lock instead of exiting, so a service that a command has started causes no restart loop.
- **D-24:** The git commands are a second formula, `workpot-git`, in the same tap, with a tarball of their own per target: `workpot-git-<version>-<target>.tar.gz` with `bin/`, `man/man1/` and `LICENSE`. They install without Workpot, and `workpot` stays as it was. `scripts/git-commands.txt` lists them.
- **D-25:** `workpot-git` has `uses_from_macos "git", since: :sonoma`. The commands need git 2.39. From Sonoma on that is the git of the Command Line Tools, which Homebrew requires. On Linux, where the git of the distribution may be older, and on older macOS, Homebrew installs its own.

### Moving from the cask to the formula

Checked on 2026-12-25 with Homebrew 7.0.22: read in its documentation and source, and tried in a Linux container with a small cask and formula of the same name.

`brew upgrade` alone does not switch: the cask is gone from the tap, and the installed 0.0.9 stays. Removing the cask and installing the formula works. The documentation describes `tap_migrations.json` for moves between taps only. The code (`cmd/update_report/reporter.rb`) would also follow an entry that points from the cask to the formula of the same tap, but it does not fit here:

- Homebrew installs the formula by itself only if the user has trusted the formula or the whole tap. Installing the cask trusted the cask alone, so most users would only see a warning with commands to run.
- It installs the formula next to the cask and leaves the app installed and running. The app writes to the catalog without the service, which is what the switch has to end.

### How `keep_alive true` behaves

Homebrew writes the service file from the formula. This is what version 7.0.22 generates:

| System          | Generated            | After a crash or `kill -9` | After a clean stop, such as `workpot serve --stop` |
| --------------- | -------------------- | -------------------------- | -------------------------------------------------- |
| macOS (launchd) | `KeepAlive` = true   | Starts again               | Starts again                                       |
| Linux (systemd) | `Restart=on-failure` | Starts again               | Stays stopped until the next login                 |

Homebrew chooses `on-failure` over `always` on purpose, so that `systemctl stop` works. The generated files were read; the restarts themselves were not tried on either system. `brew services stop` and `brew services restart` work the same on both.

`brew upgrade` does not restart the service. Homebrew then prints a hint to run `brew services restart`.

### Artifacts

| Artifact                                        | Contents                                |
| ----------------------------------------------- | --------------------------------------- |
| `workpot-X.Y.Z-aarch64-apple-darwin.tar.gz`     | `workpot` for macOS on Apple silicon    |
| `workpot-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz` | `workpot` for Linux on x86_64           |
| `workpot-git-X.Y.Z-<target>.tar.gz`, per target | The git commands with their man pages   |
| Each of them with `.sha256`                     | SHA-256 checksum, copied to the formula |

Homebrew checks the checksum on every install and upgrade. That detects a changed or broken download; it does not prove who built the file.

### Deferred

- Signing and notarisation, ARM Linux, and a formula in homebrew-core.

---

# History: Homebrew tap and cask (0.0.2 to 0.0.9)

The rest of this page is the decision of 2026-06-03, kept as it was. D-01, D-03, D-08, D-09, D-11, D-12 and D-13 still hold, for the formula instead of the cask.

## Decision

Workpot v1 is distributed exclusively via a Homebrew tap (`rubenlr/homebrew-workpot`). A single `brew install rubenlr/workpot/workpot` installs both the `Workpot.app` tray and the `workpot` CLI binary. No Apple Developer account, no DMG, no install script.

## Context

Three distribution paths were considered for v1:

- **Signed DMG (Phase 06.1):** Original plan. Requires an Apple Developer account ($99/year) for notarization. Without notarization, macOS Gatekeeper blocks app launch on first open. Ruled out: no Apple Developer account available.
- **install.sh:** A curl-pipe-bash script (`scripts/install.sh`) that downloaded GitHub Release tarballs and placed binaries. Already built in Phase 06.1. Requires users to add `~/.local/bin` to PATH manually; updates via `workpot update` subcommand (HTTP-based, adds `reqwest`/`sha2`/`tempfile` to the CLI binary). Removed in this phase (D-11).
- **Homebrew tap + cask:** Standard macOS distribution pattern. Handles PATH, Gatekeeper, and upgrades natively. No Apple Developer account required when combined with a `postflight xattr` stanza. Chosen path.

## Decisions

- **D-01:** Tap lives in a separate repo (`github.com/rubenlr/homebrew-workpot`) — standard Homebrew tap convention; `brew tap rubenlr/workpot` resolves out of the box.
- **D-02:** Tap repo auto-updated on each release via CI in the main workpot repo (`release.yml` `tap-update` job bumps version + SHA256 in the cask file and pushes a commit to `homebrew-workpot`).
- **D-03:** CI authenticates to `homebrew-workpot` via a fine-grained PAT stored as `HOMEBREW_TAP_TOKEN` in the main repo's secrets, scoped to `homebrew-workpot` only.
- **D-04:** Single `brew install rubenlr/workpot/workpot` installs both CLI binary on PATH and `Workpot.app` — mirrors the default behavior of the removed install.sh.
- **D-05:** Single Homebrew **cask** (not formula) — installs `Workpot.app` and uses a `binary` stanza to symlink the CLI binary onto PATH.
- **D-06:** CLI binary bundled **inside** the app at `Workpot.app/Contents/MacOS/workpot`. Cask `binary` stanza: `binary "Workpot.app/Contents/MacOS/workpot"`. Self-contained single artifact.
- **D-07:** New release artifact: `Workpot-<version>-aarch64.tar.gz` containing `Workpot.app` (with CLI binary at `Contents/MacOS/workpot`). Replaces the old `workpot-macos-aarch64.tar.gz` (CLI-only tarball). One artifact, one SHA256 checksum.
- **D-08:** No Apple code signing or notarization — no Apple Developer account ($99/year). App ships unsigned.
- **D-09:** Security via Homebrew's checksum mechanism: cask `sha256` field points to the `.tar.gz` artifact. Homebrew verifies SHA256 on `brew install` and `brew upgrade` — this is the integrity guarantee.
- **D-10:** Gatekeeper workaround: cask includes a `postflight` block that runs `xattr -d com.apple.quarantine` on the installed `.app`. Users never see the "unidentified developer" dialog.
- **D-11:** `scripts/install.sh` — removed entirely. INSTALL.md updated to Homebrew-only. No deprecation period.
- **D-12:** `workpot update` subcommand — removed entirely. Homebrew handles upgrades via `brew upgrade rubenlr/workpot/workpot`.
- **D-13:** DMG artifacts and DMG build jobs in `release.yml` — removed. Only `.tar.gz` (containing `.app` + CLI binary) published to GitHub Releases. No signing secrets needed.
- **D-14:** Tauri bundle targets: removed `"dmg"` from `src-tauri/tauri.conf.json` bundle targets. Kept `"app"`.
- **D-15:** This decision record — documenting the pivot: no signed DMG, Homebrew tap + cask as primary path, rationale (no Apple Developer account, simpler install, `brew upgrade` handles updates).

## Artifact contract

| Artifact                              | Contents                                                                               | SHA256 mechanism                                  | Install command                        |
| ------------------------------------- | -------------------------------------------------------------------------------------- | ------------------------------------------------- | -------------------------------------- |
| `Workpot-X.Y.Z-aarch64.tar.gz`        | `Workpot.app` with `workpot-tray` binary and `workpot` CLI at `Contents/MacOS/workpot` | Cask `sha256` field; Homebrew verifies on install | `brew install rubenlr/workpot/workpot` |
| `Workpot-X.Y.Z-aarch64.tar.gz.sha256` | SHA-256 checksum for the tarball                                                       | Used by `tap-update` CI job to patch the cask     | —                                      |

## Upgrade path

```bash
brew upgrade rubenlr/workpot/workpot
```

Replaces the `workpot update` subcommand (removed in D-12). Homebrew handles version checks, download, checksum verification, and binary replacement.

## Security

- Homebrew verifies SHA256 on `brew install` and `brew upgrade` using the cask `sha256` field — integrity is guaranteed before the app is placed in `/Applications`.
- `postflight xattr -dr com.apple.quarantine Workpot.app` in the Homebrew cask removes the quarantine attribute after install; users never see the "unidentified developer" Gatekeeper dialog.
- No network capability in the CLI binary — `reqwest`, `sha2`, `serde_json`, and `tempfile` were removed from `workpot-cli` dependencies when the `update` subcommand was deleted (D-12). The CLI binary makes no outbound connections.
- Unsigned distribution is intentional and accepted (D-08). The Gatekeeper bypass via `postflight xattr` is the sanctioned workaround until an Apple Developer account justifies the cost.

## Deferred

- **Apple code signing / notarization:** deferred until Apple Developer account ($99/year) is justified by distribution scale.
- **Homebrew core submission:** possible future phase once the tap is stable; private tap only for v1.
- **Windows / Linux distribution:** v2 scope (PLAT-01).
- **In-app tray auto-update:** out of scope for v1.

## Date

2026-06-03
