## Project

**Workpot**

Workpot is a local service and a CLI for engineers who juggle many git repositories. It syncs a local catalog of repos, keeps their git state current, and makes it fast to find the right project and open it in an editor. It has no graphical interface: other programs build on `--json` output and on the socket of the service.

Build tools that are useful to the maintainer first, and package them so that the community can reuse each one without Workpot.

**Core Value:** You always know which repo you need and can open it in seconds, with git context visible before you switch.

### Constraints

- **Platforms**: macOS on Apple silicon and Linux on x86_64. Everything builds and passes its tests on both
- **Privacy**: Local-only. Catalog and config stay on disk; no accounts, no telemetry
- **Network**: Only `git` and the user's own `gh` / `glab` use it. Workpot stores no credentials
- **Search**: Metadata only; no index of file contents
- **Discovery**: Watch roots + local catalog sync + remote sources + manual register/exclude
- **Data**: Never lose tags, pins and notes of a repo. Old `config.toml` files must still load

## Architecture

The binary `workpot` and the git commands, built from five crates:

| Crate             | Holds                                                                                                                                                                                            |
| ----------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `workpot-git`     | Git helpers without knowledge of Workpot, for any program to use: repos, branches, fetch, the command runner. `workpot-core` depends on it, never the other way round                            |
| `workpot-git-cli` | The git commands, such as `git leftovers`. Parse arguments, ask and print; `workpot-git` does the rest                                                                                           |
| `workpot-core`    | Everything about repos. `domain` (types, config, no I/O), `infra` (SQLite, git, `gh` / `glab`, files), `services` (sync, clone, convert, branches, …). `AppState` in `lib.rs` is the entry point |
| `workpot-service` | Protocol types, server, client, folder watcher, scheduler. One service runs per catalog (`workpot.lock`)                                                                                         |
| `workpot-cli`     | Commands and their output. Asks the service for everything, and starts it when none runs                                                                                                         |

- **Logic lives in `workpot-core`.** The service exposes it, and the CLI shows results and sends commands. Never compute the same status in two places.
- **Clients never open SQLite.** Only the service calls `AppState::open`. `workpot db reset` deletes the files itself when no service runs.
- **Runtime:** std threads and blocking I/O; no async runtime.
- **Protocol:** one JSON object per line on a Unix socket; [docs/api.md](docs/api.md) describes it. New optional fields, methods and events keep the protocol number; anything breaking changes it.
- **Syncs run one at a time** in the service. Actions on the same repo take turns (`RepoTurn`).
- **Never hold a `Config` guard while you run a process or use the network.** `AppState::config()` returns a lock guard, and a waiting writer blocks new readers. Use `config_snapshot()` there. Lock order: folders, database, configuration.
- **Offline is normal:** a host that cannot be reached yields the last known data, never a failed sync.

## Technology Stack

| Technology                      | Purpose                                                                       |
| ------------------------------- | ----------------------------------------------------------------------------- |
| Rust 1.100, edition 2024        | All code                                                                      |
| SQLite (`rusqlite`, bundled)    | Catalog. Migrations with `rusqlite_migration`                                 |
| `git2` (vendored libgit2)       | Reads git state without a process per repo                                    |
| `git`, `gh`, `glab` (processes) | Everything that writes, fetches or talks to a host, with the user's own setup |
| `notify`                        | Watches the git directories of active repos and `config.toml`                 |
| `clap`                          | CLI                                                                           |
| `serde`, `toml`, `toml_edit`    | Config and protocol. `toml_edit` keeps the comments of the user               |
| `thiserror`, `anyhow`           | Errors: `thiserror` in the libraries, `anyhow` in the CLI                     |

Do not add: cloud sync, periodic scans of the whole disk, an async runtime in the service, a second binary for Workpot itself.

## Conventions

### Observability

- **Logging:** `log` + `env_logger`; filter with `RUST_LOG` (e.g. `workpot_service=debug,workpot_core=debug,workpot_git=debug`). A service that the CLI has started writes to `service.log` beside the database.
- **No silent failures:** Every error path returns the error or logs it at `warn` or `error`. Never discard a `Result` with `let _ =` without logging.
- **Secrets:** Never log or print passwords or tokens. Text from git and from hosts goes through `printable`.

### Code

- **Library crates forbid `unwrap` and `expect`** (clippy). More rules: [docs/agent-guides/code-quality.rust.md](docs/agent-guides/code-quality.rust.md).
- **Untrusted text:** Branch names, repo names and descriptions are written by other people. Never put them into a shell string or a script body.
- **A new config key** is changed in five places together: `crates/workpot-core/src/domain/config.rs` (field, default, validation), `infra/config_doc.rs` and `infra/settings.template.toml` in the same crate, `SETTINGS.md`, and a test in `crates/workpot-core/tests/config_doc_test.rs`.
- **A schema change** is a new `crates/workpot-core/src/infra/migrations/NNN_*.sql` plus a bump of `LATEST_SCHEMA_VERSION` in `migrations.rs`. Never edit an applied migration.

### Pull requests

- **This repository is public.** No company names, hosts, group paths, real ticket keys or e-mail addresses in code, tests, docs, commits or pull requests. Use `git.example.com`, `acme/platform` and `ABC-123`.
- Commits and pull request titles follow Conventional Commits. Fill in `.github/pull_request_template.md`.
- Never edit the version or `CHANGELOG.md` in a pull request: tagpr does both in its release pull request. The label `v::minor` or `v::major` asks for more than a patch; [docs/releasing.md](docs/releasing.md) has the release flow.
- A change of behaviour updates the matching page in the same pull request: `README.md`, `INSTALL.md`, `SETTINGS.md`, `docs/FEATURES.md`, `docs/sync.md`, `docs/api.md`, `docs/json-output.md`.
- There is no formatter for Markdown and YAML. Keep the style of the file.

## rr-test Project Testing Context

### Stack

- **Language:** Rust 1.100 (edition 2024)
- **Crates:** `workpot-git`, `workpot-core`, `workpot-service`, `workpot-cli`
- **Test runner:** `cargo nextest` (`.config/nextest.toml`); coverage with `cargo-llvm-cov`
- **Build tools:** Cargo workspace, `just` recipes, `lefthook` git hooks (`lefthook.yml`), tools pinned by `mise` (`mise.toml`; Rust in `rust-toolchain.toml`)

### Test layout

- **Integration:** `crates/<crate>/tests/*_test.rs`; in `workpot-cli` also `cli_smoke.rs` and `distribution_contract.rs`. This is the primary coverage
- **Unit:** inline `#[cfg(test)]`, for what cannot be reached from outside
- **Naming:** files `snake_case` with a `_test` suffix; a test name says what holds, e.g. `repo_that_is_gone_or_broken_keeps_what_is_known`
- **Shared helpers:** `crates/workpot-core/tests/common/` (git fixtures, `FakeRemoteApi`, clone environment)

### Run command

| Scope                      | Command                                                                                 |
| -------------------------- | --------------------------------------------------------------------------------------- |
| Everything                 | `just test` (`cargo nextest run --workspace --all-targets`)                             |
| One crate                  | `cargo nextest run -p workpot-core --all-targets`                                       |
| Format and lint            | `just fmt-check`                                                                        |
| Coverage (local)           | `just coverage`, writes `lcov-rust.info`                                                |
| Pre-commit (changed files) | `lefthook run pre-commit`: format and re-stage, then clippy and all tests               |
| Pre-push                   | `lefthook run pre-push`: format check, clippy and all tests, when Rust files are pushed |

CI has no macOS runner for pull requests, so run `just test` on a Mac as well.

### Philosophy

Business logic, git, index and catalog behaviour are tested through `workpot-core` integration tests with real temporary git repos. The service is tested through its socket, and the CLI through its binary. Fake only the edge: `RemoteApi` and `CommandRunner` fakes, or `WORKPOT_CLI_DIR` with stubs for `gh` and `glab`. Never use the network, or the real catalog, config or home directory of the user. Flake policy: deterministic fixtures; wait on a condition with a deadline, not on a fixed sleep. Do not weaken or skip a test to get to green. Coverage feeds SonarCloud (`lcov-rust.info`); the quality gate is zero new issues, not a coverage floor.
