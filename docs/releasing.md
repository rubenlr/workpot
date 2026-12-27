# Releasing Workpot

Every PR merged to `master` is released. [tagpr](https://github.com/Songmu/tagpr) opens a **release PR**, `chore(release): vX.Y.Z`, and GitHub merges it when its checks pass. Nobody approves it.

## Ship a release

Merge a feature PR. [`tagpr.yml`](../.github/workflows/tagpr.yml) opens the release PR and turns on auto-merge. After that merge it creates the tag and the GitHub Release, and calls [`release.yml`](../.github/workflows/release.yml) to build and upload the tarballs and update the two formulas of the Homebrew tap. PRs merged while a release PR is still open go into the same release.

To hold a release, turn off auto-merge on the release PR. The next push to `master` turns it on again.

## Setup

An admin does this once:

- **Secret `RELEASE_TOKEN`:** a fine-grained personal access token for this repository with _Contents_ and _Pull requests_ read and write, and _Issues_ read. Renew it before it expires.
- **Settings → General → Pull requests** → _Allow auto-merge_.
- **Branch ruleset of `master`:** require the status checks `code-quality (ubuntu-latest)`, `test (ubuntu-latest)`, `coverage` and `sonarcloud`. Auto-merge waits only for what the ruleset requires.

## Choosing the version

| Merged since the last release      | Next version |
| ---------------------------------- | ------------ |
| Any PR with the label `v::major`   | major        |
| Else any PR with `v::minor`        | minor        |
| Else                               | patch        |

PR titles and commit messages do not count, and neither do labels on Dependabot PRs. Label the feature PR before you merge it: the release PR does not wait for you.

## Where the version lives

| File         | Changed by                                                            |
| ------------ | --------------------------------------------------------------------- |
| `version`    | tagpr. Decides the tag                                                |
| `Cargo.toml` | tagpr, in `[workspace.package]`. All crates inherit it                |
| `Cargo.lock` | `cargo update --workspace`, which changes only the workspace's crates |

[`.tagpr`](../.tagpr) lists them. tagpr replaces only the **first** match in a file, so no crate manifest may repeat the version. A test in `crates/workpot-cli/tests/distribution_contract.rs` checks that, and that `version` and `Cargo.toml` agree.

## Flow

```mermaid
flowchart LR
  F[Merge feature PRs] --> T[tagpr.yml]
  T --> P["release PR: version, Cargo.toml, Cargo.lock, CHANGELOG"]
  P -->|checks pass, auto-merge| T2[tagpr.yml]
  T2 --> Tag["tag vX.Y.Z + GitHub Release"]
  Tag --> Bin[release.yml: 4 tarballs + checksums + tap-update]
```

## Artifacts per release

| Artifact                                                   | Runner         | Contents                                                   |
| ---------------------------------------------------------- | -------------- | ---------------------------------------------------------- |
| `workpot-X.Y.Z-aarch64-apple-darwin.tar.gz`                | `macos-latest` | The `workpot` binary for macOS on Apple silicon, `LICENSE` |
| `workpot-X.Y.Z-aarch64-apple-darwin.tar.gz.sha256`         | `macos-latest` | SHA-256 checksum of that tarball                           |
| `workpot-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz`            | `ubuntu-24.04` | The `workpot` binary for Linux on x86_64, `LICENSE`        |
| `workpot-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256`     | `ubuntu-24.04` | SHA-256 checksum of that tarball                           |
| `workpot-git-X.Y.Z-aarch64-apple-darwin.tar.gz`            | `macos-latest` | The git commands: `bin/`, `man/man1/`, `LICENSE`           |
| `workpot-git-X.Y.Z-aarch64-apple-darwin.tar.gz.sha256`     | `macos-latest` | SHA-256 checksum of that tarball                           |
| `workpot-git-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz`        | `ubuntu-24.04` | The git commands for Linux on x86_64, as above             |
| `workpot-git-X.Y.Z-x86_64-unknown-linux-gnu.tar.gz.sha256` | `ubuntu-24.04` | SHA-256 checksum of that tarball                           |

The Ubuntu image decides which glibc the Linux binary needs. `scripts/check-release-binary.sh` checks every binary of both archives, allows 2.39 at most and no library beyond glibc and libgcc. If you change the image, change that script and [INSTALL.md](../INSTALL.md#requirements) with it.

The binaries are not signed or notarised; Homebrew checks their SHA-256. See [distribution-strategy.md](distribution-strategy.md) for the reasons.

## Adding a git command

[`scripts/git-commands.txt`](../scripts/git-commands.txt) names the commands of the `workpot-git` archive, one per line. The build, the checks, the `--version` run, packing, the formula and the tests follow it. A new command `git-name` needs:

1. A `[[bin]]` named `git-name` in `crates/workpot-git-cli/Cargo.toml`. `--version` must print `git name X.Y.Z`.
2. A man page `crates/workpot-git-cli/man/git-name.1` that tells of every option of `--help`.
3. A line `git-name` in `scripts/git-commands.txt`.

Its users read about it in `docs/git-commands.md`. The text of `desc` in `docs/homebrew-tap-files/Formula/workpot-git.rb` and the tables in that folder's `README.md` say what the commands do, so look at them too.

## Release scripts

`release.yml` calls these scripts, and `crates/workpot-cli/tests/release_scripts_test.rs` tests the three that pack and publish:

| Script                               | Does                                                                                                                                                                                    |
| ------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `scripts/check-release-binary.sh`    | Checks the libraries, and on Linux the glibc version, that a binary needs                                                                                                               |
| `scripts/package-release.sh`         | Packs the two tarballs of one target, each with a checksum file                                                                                                                         |
| `scripts/check-release-artifacts.sh` | Requires exactly four tarballs and four checksum files, their contents, and that each checksum belongs to its tarball                                                                   |
| `scripts/update-homebrew-tap.sh`     | Writes both formulas and `README.md` from `docs/homebrew-tap-files` into a checkout of the tap, removes the cask, and commits once. A formula that the tap has in a newer version stays |

After a change to a formula template, check a rendered copy with `brew style` and `brew audit --strict`. Both need the file in a tap, and `brew style` turns on Homebrew's developer mode, so use a container (`ghcr.io/homebrew/brew`) rather than your own Homebrew.

## Release tag contract checklist

For every release tag (`vX.Y.Z`), keep these contracts aligned:

1. **Smoke build:** `release.yml`, started by hand with `dry_run` and tag `v0.0.0-smoke`, must pass with exactly the eight files above, named for `0.0.0-smoke`.
2. **Published release:** the same eight files, named for `X.Y.Z`, are on the GitHub Release.
3. **Tap:** the `tap-update` job has pushed a commit to `rubenlr/homebrew-workpot`, and both formulas there have the version and checksums of the published files.

If any of these three disagree on tag or artifact names, treat the release as failed.

## Testing releases

| Phase        | Trigger                                                                         | Proves                                                                                       | Does not create                 |
| ------------ | ------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- | ------------------------------- |
| **Smoke**    | [release.yml](../.github/workflows/release.yml), started by hand with `dry_run` | Both targets build, the eight files are right, and the tap update works on a copy of the tap | Tag, GitHub Release, tap commit |
| **Release**  | [tagpr.yml](../.github/workflows/tagpr.yml) after the release PR is merged      | Tag + GitHub Release + artifact upload + tap update                                          | —                               |
| **Recovery** | `workflow_dispatch` on `release.yml`                                            | Re-upload artifacts for existing tag                                                         | New version                     |

### Smoke build (`dry_run`)

Pull requests do not build the tarballs, because they use no macOS runner; they only test the scripts. After a change to the release workflow, start a smoke build by hand: **Actions → release → Run workflow**, choose the branch, set `tag` to `v0.0.0-smoke` and `dry_run` to true. It builds that branch, checks the files, rehearses the tap update on a fresh clone of the tap, and keeps the files as workflow artifacts for 7 days. The jobs that publish are skipped, and no secret is used.

```bash
gh workflow run release.yml --ref <branch> -f tag=v0.0.0-smoke -f dry_run=true
```

### Recovery

| Situation                                                | Action                                                                                                                                        |
| -------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------- |
| A job failed or got no runner                            | Re-run the failed jobs of that run. Finished builds are used again                                                                            |
| Tag + GitHub Release exist, but re-running does not help | **Actions → release → Run workflow** — set `tag` to `vX.Y.Z`, `dry_run` false                                                                 |
| Only the tap update failed                               | Re-run the failed job. It changes nothing if the tap already has the release or a newer one                                                   |
| A release script or the formula template has a bug       | Fix it and release a new patch version, because both are taken from the tag                                                                   |
| The whole tagpr run is started again after a release     | It skips the build when the release has all eight files                                                                                       |
| Wrong tag vs `version` file                              | The `ensure-master` job fails (expected)                                                                                                      |
| Re-test the build from a branch                          | Start the smoke build by hand (see above)                                                                                                     |
| Rebuild a release of 0.2.8 or older                      | Start the workflow of its tag: `gh workflow run release.yml --ref vX.Y.Z -f tag=vX.Y.Z`. The one on `master` calls its scripts in another way |

**Run workflow** builds everything again, and the new tarballs have other checksums than the published ones. Until its tap update is through, `brew install` fails with a checksum error, so see that run to its end.

Do **not** push `v*` tags manually for routine releases.

## Workflows reference

| Workflow                                        | Role                                                                                     |
| ----------------------------------------------- | ---------------------------------------------------------------------------------------- |
| [tagpr.yml](../.github/workflows/tagpr.yml)     | Push to `master` → release PR; after its merge, tag + GitHub Release + `release.yml`     |
| [release.yml](../.github/workflows/release.yml) | Smoke build (`dry_run`), macOS and Linux build, `gh release upload`, Homebrew tap update |
| [ci.yml](../.github/workflows/ci.yml)           | PR tests, coverage, SonarCloud. Push to `master` → SonarCloud scan                       |

## Squash commit = PR title + description

An admin sets this once: **Settings → General → Pull requests** → _Allow squash merging_ → **Default to pull request title and description**.

PR titles become the changelog entries, so write them for readers of the changelog.

## Distribution: Homebrew formula

Users install with `brew install rubenlr/workpot/workpot` and run the service with `brew services start workpot`. `brew install rubenlr/workpot/workpot-git` installs the git commands alone. See [INSTALL.md](../INSTALL.md) for users and [distribution-strategy.md](distribution-strategy.md) for the decisions.
