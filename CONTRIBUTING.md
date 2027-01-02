# Contributing to Workpot

## Dev setup

[mise](https://mise.jdx.dev) installs every tool the project needs, at the versions CI uses. You also need a C compiler, for SQLite and libgit2: on macOS the Xcode Command Line Tools (`xcode-select --install`), on Linux for example `build-essential`.

```bash
brew install mise
git clone https://github.com/rubenlr/workpot
cd workpot
mise trust
mise install
mise exec -- just setup   # tools and git hooks
```

[Activate mise in your shell](https://mise.jdx.dev/getting-started.html) so that `cargo` and `just` resolve to the pinned versions. Without it, prefix commands with `mise exec --`. Check with `rustc --version`: it must report 1.100, not a Homebrew Rust.

| Version of        | Pinned in             |
| ----------------- | --------------------- |
| Rust              | `rust-toolchain.toml` |
| Everything else   | `mise.toml`           |
| Exact resolutions | `mise.lock`           |

Run `mise lock` after you change a version, and commit `mise.lock`. Dependabot does not update `mise.toml`; use `mise upgrade --bump`.

### Git hooks

`just setup` installs the [lefthook](https://lefthook.dev) hooks from `lefthook.yml`:

- **pre-commit** formats and re-stages Rust files, then runs clippy and all tests. It does nothing when no Rust file is staged.
- **pre-push** checks the format and runs clippy and all tests, when you push Rust files, manifests or `Cargo.lock`.

`LEFTHOOK=0 git commit` skips the hooks once.

## Platforms

The workspace is five crates: `workpot-git`, `workpot-git-cli`, `workpot-core`, `workpot-service` and `workpot-cli`. Everything must build and pass its tests on macOS and on Linux.

CI runs on Ubuntu only, so nothing in a pull request tests macOS. If you have a Mac, run `just test` there before you open one, and say so in the pull request.

Use `#[cfg(target_os = "macos")]` on a test only when the behaviour itself is macOS-only, and say why in a comment.

## Checks before every pull request

```bash
just precommit   # release build, format with fixes, then format check and clippy
just test        # all tests of all crates (alias: just try)
```

Tests run with [cargo-nextest](https://nexte.st), which `mise install` provides; its settings are in `.config/nextest.toml`. It runs the tests of all binaries at the same time, each test in a process of its own. Run one test with `cargo nextest run -p workpot-core <part of its name>`.

Or one by one:

```bash
just fmt-fix     # rewrite formatting and apply compiler suggestions
just fmt-check   # format check and clippy, changes nothing
just build       # release build of the `workpot` binary
just coverage    # coverage with cargo-llvm-cov, written to lcov-rust.info
```

CI enforces the jobs in `.github/workflows/ci.yml`:

| Job             | What it does                                                                                                          |
| --------------- | --------------------------------------------------------------------------------------------------------------------- |
| `code-quality`  | `cargo fmt --check`, clippy with warnings as errors, and the results of clippy and Scorecard for code scanning        |
| `test`          | `cargo nextest run --workspace --all-targets` on Ubuntu                                                               |
| `coverage`      | Test coverage of all crates                                                                                           |
| `sonarcloud`    | SonarCloud scan with that coverage. Fails when the quality gate fails                                                 |

There is no formatter for Markdown, YAML and TOML. Keep the style of the file that you edit.

Rust style config:

- `rustfmt.toml`: edition 2024. Import grouping uses unstable options, so stable `cargo fmt` may print warnings about them.
- `clippy.toml` in `workpot-core` and `workpot-service`: no `unwrap` or `expect` in library code. Integration tests allow them with a crate attribute. `workpot-cli` is not restricted.

### Dependency audits

CI does not check licences and advisories yet. Do it by hand when you add or update a dependency:

```bash
cargo install cargo-deny
cargo deny --config .github/ci-assist/deny.toml check
```

The `advisories` part fails today because of dependencies that need an update or a decision, so look only for new entries there.

## SonarCloud (zero-issues gate)

Analysis targets [SonarCloud project `workpot`](https://sonarcloud.io/project/configuration?id=workpot) (`rubenlr` org). Config: `.github/ci-assist/sonar-project.properties`; CI job `sonarcloud` in `.github/workflows/ci.yml` (runs after `coverage`, fails if the quality gate fails).

### One-time setup (repo admin)

1. **GitHub ↔ SonarCloud** — In [project configuration](https://sonarcloud.io/project/configuration?id=workpot), bind this repository (`rubenlr/workpot`) so PR decoration and analysis run under `workpot` (not the duplicate `rubenlr_workpot` project).
2. **`SONAR_TOKEN`** — [Account → Security](https://sonarcloud.io/account/security) → generate token → GitHub repo **Settings → Secrets → Actions** → `SONAR_TOKEN`.
3. **Quality gate “zero issues”** — Default [Sonar way](https://sonarcloud.io/organizations/rubenlr/quality_gates) allows ratings/coverage slack, not a hard zero. Create a custom gate and assign it to `workpot`:

   | Scope        | Metric                     | Operator        | Threshold |
   | ------------ | -------------------------- | --------------- | --------- |
   | Overall Code | Issues                     | is greater than | 0         |
   | New Code     | Issues                     | is greater than | 0         |
   | Overall Code | Vulnerabilities            | is greater than | 0         |
   | New Code     | Vulnerabilities            | is greater than | 0         |
   | New Code     | Security Hotspots Reviewed | is less than    | 100       |

   Assign: [Quality Gate for workpot](https://sonarcloud.io/project/quality_gate?id=workpot) → your custom gate.

Until the first successful PR analysis, SonarCloud shows no quality gate; after that, any open issue fails CI.

## Pull requests and releases

- **Squash merge only** into `master` (branch ruleset).
- **PR title + description → squash commit** on `master` (repo setting, not ruleset). An admin sets it once: **Settings → General → Pull requests** → _Allow squash merging_ → **Default to pull request title and description**.

- Write the **PR title** in [Conventional Commits](https://www.conventionalcommits.org/) form (`feat:`, `fix:`, `feat!:`, …) for readable squash commit messages.
- **Version label:** add `v::minor` or `v::major` when the change needs more than a patch release. The PR title does not affect the version.
- **Do not edit** the version or `CHANGELOG.md`. [tagpr](https://github.com/Songmu/tagpr) opens a release PR that does both. It merges by itself when its checks pass, which publishes the release.

See [docs/releasing.md](docs/releasing.md).

## Versioning and deprecation policy

The workspace ships **one version** across all crates. The `version` file and `Cargo.toml` in the repo root hold it, and tagpr changes both.

A release is a patch unless a merged PR has the label `v::minor` or `v::major`. Every merged PR is released.

Breaking changes: document in the PR body and changelog; use `feat!:` / `BREAKING CHANGE:` per [SemVer](https://semver.org/) when you intentionally ship a breaking release.
