# Contributing to Workpot

## Dev setup

[mise](https://mise.jdx.dev) installs every tool the project needs, at the versions CI uses. On macOS you also need the Xcode Command Line Tools (`xcode-select --install`).

```bash
brew install mise
git clone https://github.com/rubenlr/workpot
cd workpot
mise trust
mise install
mise exec -- just setup   # npm packages, Chromium for Storybook tests, git hooks
```

[Activate mise in your shell](https://mise.jdx.dev/getting-started.html) so that `cargo`, `pnpm` and `just` resolve to the pinned versions. Without it, prefix commands with `mise exec --`. Check with `rustc --version`: it must report 1.100, not a Homebrew Rust.

| Version of        | Pinned in                         |
| ----------------- | --------------------------------- |
| Rust              | `rust-toolchain.toml`             |
| pnpm              | `package.json` (`packageManager`) |
| Everything else   | `mise.toml`                       |
| Exact resolutions | `mise.lock`                       |

Run `mise lock` after you change a version, and commit `mise.lock`. Dependabot does not update `mise.toml`; use `mise upgrade --bump`.

### Git hooks

`just setup` installs the [lefthook](https://lefthook.dev) hooks from `lefthook.yml`:

- **pre-commit** fixes and re-stages the staged files (eslint, Prettier, `cargo fmt`), then runs clippy, cargo tests, svelte-check and the related Vitest tests for the file types you changed.
- **pre-push** checks formatting, then runs the full Rust or frontend checks and tests, each only when you push files of that kind.

`LEFTHOOK=0 git commit` skips the hooks once.

## Platform

v1 is **macOS-only** for the menu-bar tray (`workpot-tray`, `src-tauri`). The CLI (`workpot`, with `workpot-core` and `workpot-service`) builds on Linux and macOS.

| Recipe                        | macOS                                            | Linux                                                 |
| ----------------------------- | ------------------------------------------------ | ----------------------------------------------------- |
| `just launch`                 | Tray dev (`tauri dev`)                           | N/A                                                   |
| `just build`                  | CLI release + `Workpot.app`                      | CLI only: `cargo build --release -p workpot-cli`      |
| `just test` / `just try`      | Full local tests: cargo + vitest + `tauri:build` | Partial: the `cargo test` command below + `pnpm test` |
| `just fmt-check`              | Yes                                              | Yes (Ubuntu `code-quality` job)                       |
| `just pre` / `just precommit` | Yes                                              | No (`build` needs macOS tray)                         |

CI runs on Ubuntu only: `code-quality` (fmt, clippy on core+service+cli), `test-linux` (core+service+cli tests), `frontend` (format, lint, svelte-check, vitest) and `coverage`. Nothing in CI tests macOS or `workpot-tray`, so run `just test` on a Mac before you open a pull request.

`workpot-core`, `workpot-service` and `workpot-cli` tests must pass on both systems. To run what `test-linux` runs:

```bash
cargo test -p workpot-core -p workpot-service -p workpot-cli --all-targets
```

Use `#[cfg(target_os = "macos")]` on a test only when the behaviour itself is macOS-only, and say why in a comment.

## Required gates before every PR

CI enforces the checks in `.github/workflows/ci.yml`. Locally:

```bash
just precommit   # macOS only: build (CLI release + tray bundle) + fmt-check (+ auto-fix via fix)
just try         # macOS only: alias for `just test`
just test        # macOS only: cargo test, vitest coverage, tauri:build; CI does not run these on macOS
```

Or step by step:

```bash
just fmt-fix     # rewrite formatting first
just fmt-check   # strict fmt + clippy + frontend format/lint/check
just test        # macOS only: cargo test + vitest coverage + CI bundle smoke (after fmt-check)
just build       # macOS only: release CLI + `pnpm run tauri:build`
```

Frontend formatting and lint (also run in CI):

```bash
pnpm run format      # Prettier (Svelte + Tailwind plugins)
ppnpm run format:check
pnpm run lint        # eslint --fix (unused imports, svelte flat config)
pnpm run check       # svelte-check (compiler types)
pnpm test
```

Rust style config at the repo / crate root:

- `rustfmt.toml` — edition 2024; import grouping uses unstable rustfmt options (`unstable_features = true`; needs `cargo +nightly fmt` for full effect on stable you may see warnings only).
- `crates/workpot-core/clippy.toml` and `crates/workpot-service/clippy.toml` — MSRV and `disallowed-methods` for `unwrap`/`expect` in **library** code; integration tests allow those via crate attribute. `workpot-cli` and `workpot-tray` are not restricted.

Install optional policy tools (for manual runs while gates are disabled):

```bash
cargo install cargo-deny cargo-audit
```

`just coverage` measures Rust coverage with `cargo-llvm-cov`, which mise installs. It produces `lcov-core-cli.info` and `lcov-tray.info` (not a single `lcov.info`). CI measures core, service and CLI only, in `lcov-rust.info`.

### Dependency audits (disabled until Tauri 3)

Tauri 2.x pulls an unmaintained Linux GTK3 stack and build-time `unic-*` crates via `urlpattern`. Those dependencies are not linked into the macOS `Workpot.app` (`cargo tree --target aarch64-apple-darwin -i gtk` is empty).

**Disabled in CI and `just check`:** `cargo deny` (advisories) and `cargo audit`. Re-enable after adopting stable Tauri 3 in `src-tauri/Cargo.toml` and `package.json`.

**Manual run (optional):**

```bash
cargo deny check --config .github/ci-assist/deny.toml
cargo audit
```

Expect informational unmaintained/advisory warnings until upstream fixes land.

**Re-enable checklist (Tauri 3 stable):**

1. Bump `tauri` / `@tauri-apps/*` to Tauri 3; full tray smoke on macOS.
2. Uncomment `cargo deny` / `cargo audit` in `justfile` (`check` recipe) and `.github/workflows/ci.yml` (ubuntu `fmt` job).
3. Run `cargo audit` — goal: zero or minimal unmaintained warnings without expanding `.github/ci-assist/deny.toml` ignores.
4. Trim `[advisories].ignore` in `.github/ci-assist/deny.toml` to only what remains (may add `RUSTSEC-2024-0429` for `glib` if still needed).
5. Verify `cargo tree -i gtk` and `cargo tree -i unic-ucd-ident` are clean or shrunk; run `just precommit` and confirm CI green.

References: [Tauri #11928](https://github.com/tauri-apps/tauri/issues/11928), [Tauri GTK4 PR #14684](https://github.com/tauri-apps/tauri/pull/14684).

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

4. **Branch protection** — Ruleset `.github/rulesets/ci.json` already requires the `sonarcloud` status check on `master` PRs.

Until the first successful PR analysis, SonarCloud shows no quality gate; after that, any open issue fails CI.

## Pull requests and releases

- **Squash merge only** into `master` (branch ruleset).
- **PR title + description → squash commit** on `master` (repo setting, not ruleset). One-time setup (admin):

  ```bash
  bash scripts/configure-github-merge-defaults.sh
  ```

  Or: **Settings → General → Pull requests** → _Allow squash merging_ → **Default to pull request title and description**.

- Write the **PR title** in [Conventional Commits](https://www.conventionalcommits.org/) form (`feat:`, `fix:`, `feat!:`, …) for readable squash commit messages.
- **Feature PRs:** do not bump `version` or edit `CHANGELOG.md` — no release gate.
- **Release PRs:** bump repo-root `version`, add a `## [X.Y.Z]` section to `CHANGELOG.md`, run `just version`, merge when **release-check** passes. Push to `master` tags and publishes when `version` exceeds the latest release.

See [docs/releasing.md](docs/releasing.md).

## Versioning and deprecation policy

The workspace ships **one version** across all crates and the Tauri app. Source of truth: repo-root `version` file, synced via `just version`.

Releases are manual: you choose the semver in the shipping PR. It must be strictly greater than the latest `v*` tag. Conventional PR titles help you group changelog bullets; they do not auto-bump the version.

Breaking changes: document in the PR body and changelog; use `feat!:` / `BREAKING CHANGE:` per [SemVer](https://semver.org/) when you intentionally ship a breaking release.
