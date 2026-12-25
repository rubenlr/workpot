# Releasing Workpot

Manual version control — no Release Please, no separate release PR. Bump the version in the **same PR** you use to ship.

## Source of truth

Repo-root [`version`](../version) holds the workspace semver (no `v` prefix), e.g. `0.0.2`.

One command syncs every manifest and lockfile:

```bash
just version          # write/sync
just version-check    # verify only (CI uses this via release-check)
```

Updates: `crates/workpot-core/Cargo.toml`, `crates/workpot-service/Cargo.toml`, `crates/workpot-cli/Cargo.toml`, `src-tauri/Cargo.toml` (including the path dependencies between them), `package.json`, `src-tauri/tauri.conf.json`, and `Cargo.lock`. In `Cargo.lock` only the workspace's own versions change; other crates are not upgraded.

## Ship checklist

1. Edit [`version`](../version) — must be **strictly greater** than the latest `v*` tag and than `master`'s current `version`.
2. Add a `## [X.Y.Z]` section to [`CHANGELOG.md`](../CHANGELOG.md) with at least one `- ` bullet.
3. Run `just version` and commit `version`, `CHANGELOG.md`, and all synced files.
4. Merge when CI is green (including **release-check**).

On push to `master`, [`release-publish.yml`](../.github/workflows/release-publish.yml) compares `version` to the latest tag. If it increased, it creates tag `vX.Y.Z`, a GitHub Release from the changelog section, then chains [`release.yml`](../.github/workflows/release.yml) to build and upload the tarballs and update the Homebrew tap.

**Feature PRs** that do not touch `version` or `CHANGELOG.md`: `release-check` skips — no bump required.

## Flow

```mermaid
flowchart LR
  subgraph pr [Release PR]
    V[Edit version]
    C[Edit CHANGELOG]
    J[just version]
    V --> J
    C --> J
    J --> CI[release-check]
  end
  CI --> Merge[Merge to master]
  Merge --> Pub[release-publish]
  Pub -->|"version gt latest tag"| Tag["tag vX.Y.Z + GitHub Release"]
  Tag --> Bin[release.yml: 2 tarballs + checksums + tap-update]
```

## PR gate: release-check

When a PR changes `version` or `CHANGELOG.md`, CI runs `scripts/check-release-pr.sh`:

| Check                 | Rule                                                                |
| --------------------- | ------------------------------------------------------------------- |
| Skip                  | No `version` or `CHANGELOG.md` in PR diff                           |
| Not below any release | `version` > latest `v*` tag (if any)                                |
| Ahead of master       | `version` > `origin/master:version`                                 |
| Sync drift            | All manifests/lockfiles match `version` (`just version-check`)      |
| Release notes         | `## [version]` with at least one `- ` bullet before the next `## [` |

## Artifacts per release

| Artifact                                               | Runner         | Contents                                                   |
| ------------------------------------------------------ | -------------- | ---------------------------------------------------------- |
| `workpot-X.Y.Z-aarch64-apple-darwin.tar.gz`            | `macos-latest` | The `workpot` binary for macOS on Apple silicon, `LICENSE` |
| `workpot-X.Y.Z-aarch64-apple-darwin.tar.gz.sha256`     | `macos-latest` | SHA-256 checksum of that tarball                           |
| `workpot-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz`        | `ubuntu-24.04` | The `workpot` binary for Linux on x86_64, `LICENSE`        |
| `workpot-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256` | `ubuntu-24.04` | SHA-256 checksum of that tarball                           |

The Ubuntu image decides which glibc the Linux binary needs. `scripts/check-release-binary.sh` allows 2.39 at most and no library beyond glibc and libgcc. If you change the image, change that script and [INSTALL.md](../INSTALL.md#requirements) with it.

The binaries are not signed or notarised; Homebrew checks their SHA-256. See [distribution-strategy.md](distribution-strategy.md) for the reasons.

## Release scripts

`release.yml` calls these scripts, and `crates/workpot-cli/tests/release_scripts_test.rs` tests the three that pack and publish:

| Script                               | Does                                                                                                                                 |
| ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------ |
| `scripts/check-release-binary.sh`    | Checks the libraries, and on Linux the glibc version, that a binary needs                                                            |
| `scripts/package-release.sh`         | Packs one binary as a tarball with a checksum file                                                                                   |
| `scripts/check-release-artifacts.sh` | Requires exactly two tarballs and two checksum files, and that each checksum belongs to its tarball                                  |
| `scripts/update-homebrew-tap.sh`     | Writes `Formula/workpot.rb` and `README.md` from `docs/homebrew-tap-files` into a checkout of the tap, removes the cask, and commits |

After a change to the formula template, check a rendered copy with `brew style` and `brew audit --strict`. Both need the file in a tap, and `brew style` turns on Homebrew's developer mode, so use a container (`ghcr.io/homebrew/brew`) rather than your own Homebrew.

## Release tag contract checklist

For every release tag (`vX.Y.Z`), keep these contracts aligned:

1. **Smoke build:** `release.yml`, started by hand with `dry_run` and tag `v0.0.0-smoke`, must pass with exactly the four files above, named for `0.0.0-smoke`.
2. **Published release:** the same four files, named for `X.Y.Z`, are on the GitHub Release.
3. **Tap:** the `tap-update` job has pushed a commit to `rubenlr/homebrew-workpot`, and the formula there has the version and checksums of the published files.

If any of these three disagree on tag or artifact names, treat the release as failed.

## Testing releases

| Phase        | Trigger                                                                         | Proves                                                                                      | Does not create                 |
| ------------ | ------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- | ------------------------------- |
| **Smoke**    | [release.yml](../.github/workflows/release.yml), started by hand with `dry_run` | Both targets build, the four files are right, and the tap update works on a copy of the tap | Tag, GitHub Release, tap commit |
| **PR**       | `release-check` (when bumping version)                                          | Version sync + changelog                                                                    | Tag                             |
| **master**   | [release-publish.yml](../.github/workflows/release-publish.yml) on version bump | Tag + GitHub Release + artifact upload + tap update                                         | —                               |
| **Recovery** | `workflow_dispatch` on `release.yml`                                            | Re-upload artifacts for existing tag                                                        | New version                     |

### Smoke build (`dry_run`)

Pull requests do not build the tarballs, because they use no macOS runner; they only test the scripts. After a change to the release workflow, start a smoke build by hand: **Actions → release → Run workflow**, choose the branch, set `tag` to `v0.0.0-smoke` and `dry_run` to true. It builds that branch, checks the files, rehearses the tap update on a fresh clone of the tap, and keeps the files as workflow artifacts for 7 days. The jobs that publish are skipped, and no secret is used.

```bash
gh workflow run release.yml --ref <branch> -f tag=v0.0.0-smoke -f dry_run=true
```

### Recovery

| Situation                                                | Action                                                                                      |
| -------------------------------------------------------- | ------------------------------------------------------------------------------------------- |
| A job failed or got no runner                            | Re-run the failed jobs of that run. Finished builds are used again                          |
| Tag + GitHub Release exist, but re-running does not help | **Actions → release → Run workflow** — set `tag` to `vX.Y.Z`, `dry_run` false               |
| Only the tap update failed                               | Re-run the failed job. It changes nothing if the tap already has the release or a newer one |
| A release script or the formula template has a bug       | Fix it and release a new patch version, because both are taken from the tag                 |
| Wrong tag vs `version` file                              | The `ensure-master` job fails (expected)                                                    |
| Re-test the build from a branch                          | Start the smoke build by hand (see above)                                                   |

**Run workflow** builds everything again, and the new tarballs have other checksums than the published ones. Until its tap update is through, `brew install` fails with a checksum error, so see that run to its end.

Do **not** push `v*` tags manually for routine releases.

## Workflows reference

| Workflow                                                        | Role                                                                                     |
| --------------------------------------------------------------- | ---------------------------------------------------------------------------------------- |
| [release-publish.yml](../.github/workflows/release-publish.yml) | Push to `master` → tag + GitHub Release + chain `release.yml` when `version` increases   |
| [release.yml](../.github/workflows/release.yml)                 | Smoke build (`dry_run`), macOS and Linux build, `gh release upload`, Homebrew tap update |
| [ci.yml](../.github/workflows/ci.yml)                           | PR tests, coverage, SonarCloud, release-check. Push to `master` → SonarCloud scan        |

## Squash commit = PR title + description

Configure once so squash merges default to PR title and description:

```bash
bash scripts/configure-github-merge-defaults.sh
```

Manual: **Settings → General → Pull requests** → _Allow squash merging_ → **Default to pull request title and description**.

Conventional **PR titles** (`feat:`, `fix:`, …) group changelog entries you write manually; they do not auto-bump the version.

## Distribution: Homebrew formula

Users install with `brew install rubenlr/workpot/workpot` and run the service with `brew services start workpot`. See [INSTALL.md](../INSTALL.md) for users and [distribution-strategy.md](distribution-strategy.md) for the decisions.
