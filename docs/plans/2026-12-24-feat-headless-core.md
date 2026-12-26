---
title: Workpot as a headless local service (roadmap phases 1 to 4)
type: feat
date: 2026-12-24
origin: Workpot core roadmap (private doc, 2026-12-23), phases 1 to 4
---

## Goal

Turn Workpot from a macOS tray app into a headless local service that knows your projects, worktrees, merge requests and tickets, and keeps them current in the background. The API comes first; the CLI and MCP are clients of it. In this plan MR means both GitLab merge requests and GitHub pull requests.

| Phase                  | Steps      | Release |
| ---------------------- | ---------- | ------- |
| 1. Service and CLI     | S1 to S14  | 0.1.0   |
| 2. MRs                 | S15 to S20 | 0.2.0   |
| 3. Group by ticket     | S21 to S24 | 0.3.0   |
| Checkpoint (see below) | none       | none    |
| 4. MCP and settings    | S25 to S29 | 0.4.0   |

| Req | Requirement                                                                                    | Steps              |
| --- | ---------------------------------------------------------------------------------------------- | ------------------ |
| R1  | Final tray release with the fixes already on master                                            | S1                 |
| R2  | Core and CLI tests run on Linux in CI as well as macOS                                         | S2, S13            |
| R3  | Branch listing, ahead/behind and sorting live in `workpot-core`                                | S3                 |
| R4  | `workpot serve`: versioned API on a Unix socket that only the user can open                    | S4, S5             |
| R5  | CLI is a client and starts the service when needed; the service is the only database writer    | S5, S6, S13        |
| R6  | One sync at a time inside the service, whoever asked for it                                    | S5                 |
| R7  | CLI gains pin, alias, notes, hide branch, switch branch, pull and push                         | S7                 |
| R8  | `--json` on `list` and `search`, and a new `status` command                                    | S8                 |
| R9  | Live events when a project, branch or worktree changes                                         | S9                 |
| R10 | Watch active projects closely, refresh the rest rarely                                         | S10                |
| R11 | Reload `config.toml` on change and keep the last valid version                                 | S11                |
| R12 | Homebrew formula with a service block replaces the cask                                        | S12, S14           |
| R13 | Remove Tauri, Svelte and the JavaScript tooling                                                | S13                |
| R14 | Read MRs with draft, approval, pipeline and merge status from GitLab and GitHub                | S15, S16           |
| R15 | `merge_requests` table keyed by host, project and number, with last-fetched time               | S17                |
| R16 | Match MRs to worktrees by project and source branch, forks included                            | S17                |
| R17 | One status per MR: needs you, waiting, ready, failing or draft                                 | S17                |
| R18 | Poll open MRs, slow down when a host is unreachable, show last status and age                  | S18                |
| R19 | `workpot mrs`, and an event when an MR changes                                                 | S18                |
| R20 | Desktop notifications: approved, pipeline failed, review requested, on macOS and Linux         | S19                |
| R21 | Ticket key from branch name, then MR title, by configurable pattern; manual link               | S21                |
| R22 | `workpot tickets` and `workpot ticket KEY`                                                     | S21                |
| R23 | Dropped on 2026-12-25: `workpot start KEY --repo a --repo b`                                   | none               |
| R24 | `workpot finish KEY` removes only merged, clean, pushed worktrees                              | S23                |
| R25 | `workpot mcp` over stdio with the official Rust SDK, read tools                                | S25                |
| R26 | Settings tools (explain, propose, apply) and `workpot settings approve` for dangerous settings | S27                |
| R27 | Display settings move out of the service into the CLI                                          | S28                |
| R28 | Each phase ends in a release the user can live with                                            | S14, S20, S24, S29 |

## How to run this plan

- `origin` is GitHub. Plan runners that ship only through GitLab merge requests stop on every step here. Use the step workflow below instead.
- Work strictly in order, S1 to S29, and skip steps marked `status: dropped`. One branch and one pull request per step, cut from an up-to-date `master` after the previous step has merged. `master` accepts squash merges only and requires review threads to be resolved and CodeQL to pass.
- Commit this file with the S1 pull request.
- At the start of the run, ask the user once whether you may squash-merge your own green pull requests. Without a clear yes, stop at each green pull request and wait.
- **S1, S14, S20, S24 and S29 publish.** Merging a `version` bump to `master` creates a tag, a GitHub release and a Homebrew tap commit. Ask the user before merging each of them, even with a general yes.
- Do not bump `version` outside those steps: between S6 and S13 `master` holds both a service and an old tray, and must not be released.
- The current run goes through S20 and then stops (decided on 2026-12-25).
- After S24, stop at the checkpoint below.

## Step workflow

Every step goes through the same eight phases, driven by the skills of the user's `rrraw` plugin.

**Setup, once per run**

- `<rrraw>` is the plugin root: `jq -r '.plugins["rrraw@ai-plugins"][0].installPath' ~/.claude/plugins/installed_plugins.json`.
- Most of these skills cannot be started with the Skill tool. Read `<rrraw>/skills/<name>/SKILL.md` and follow it with the arguments given below. Paths inside a skill are relative to `<rrraw>`; run its scripts from this repo.
- `s-refactor`, `s-tester` and `s-review` need `code-review-graph`. If `command -v code-review-graph` finds nothing, ask the user before installing it with `uv tool install 'code-review-graph>=2.4,<3'`. Do not start S1 without it.
- Work in this checkout, not in a separate worktree, because `s-refactor` supports only the main working tree. No other session may write here during the run.

**Who does what**

- The main session picks the next step, starts one general-purpose agent for it, waits, and records the result in `.ai/implement-plan/2026-12-24-feat-headless-core/ledger.md` (branch, commits, pull request, result of each phase, open decisions). It never starts two steps at once.
- The step agent gets the step's section, Conventions, Verify and this section, and runs the phases in order. Where a skill says `generalPurpose`, use the `general-purpose` agent type. If the step agent cannot start agents itself, the main session runs that phase.
- The step agent cannot ask the user. Where a skill wants to ask, it returns the question and the phase name; the main session asks, then resumes from that phase on the same branch.

| #   | Phase     | Skill        | What to do                                                                                  | Done when                                 |
| --- | --------- | ------------ | ------------------------------------------------------------------------------------------- | ----------------------------------------- |
| 1   | branch    | `s-git`      | Update `master` from `origin`, then create `<type>/s<n>-<slug>`                             | The branch starts at `origin/master`      |
| 2   | implement | `s-coder`    | Build only this step, with `refs/rust.md` for Rust. Run Verify, then commit through `s-git` | Verify is green and the work is committed |
| 3   | refactor  | `s-refactor` | `--scope MR --base master --max-epochs 10`, then commit                                     | Status is `complete`                      |
| 4   | tests     | `s-tester`   | `--complete-missing-tests --scope paths:<csv> --max-epochs 10`, then commit                 | `final_status` is `ok`                    |
| 5   | review    | `s-review`   | `--code --security --fix --scope MR --base master`, then run Verify and commit              | Decision is `pass`                        |
| 6   | ship      | `s-gh`       | Set `status: done` under the step's heading and commit it, then follow Default PR ship      | A draft pull request exists               |
| 7   | fix       | `s-gh`       | Wait for every check, then fix failing checks (`s-ci --fix --pr`) and review threads        | Checks are green and no thread is open    |
| 8   | merge     | `s-gh`       | `--smerge-pull`, only with the user's yes as described above                                | Merged, `master` is green and pulled      |

**Rules that differ from the skills**

- **Tests scope:** `--scope diff` sees only uncommitted files, and the work is already committed. Build `<csv>` from `python3 <rrraw>/skills/s-git/scripts/change_context.py files --target mr --base master`.
- **No source code in the diff** (a release or docs step): skip phases 3 and 4 and note it in the ledger. Phase 5 still runs.
- **Security findings:** `s-review` reports them but does not fix them. Fix each one inside this step's scope with `s-coder`, then run phase 5 once more. If one is still there, stop.
- **Refactor `partial` with `confirmation_pending`:** run phase 3 once more. Any other `partial` is a stop.
- **Pull request text:** the title follows Conventional Commits and the body follows `.github/pull_request_template.md`. These win over the skill's own template.
- **Review threads:** after a fix, reply with the commit and resolve the thread with the GraphQL mutation `resolveReviewThread`. For a false positive, reply with the evidence and leave it open; the main session asks the user, because an open thread blocks the merge.
- **Waiting for checks:** wait on the runs of the current commit with `s-gh`'s `scripts/wait-run.py`, in the background. Judge the result with `rr-ci pre-merge-status <number>`, not with GitHub's `mergeable` field.

**Stops**

- Resume without asking, at most three times per step: network or GitHub unreachable, or checks still running when the agent returned.
- Everything else goes to the user with three choices: continue after they step in, abort, or skip the step. Later steps build on earlier ones, so say what skipping would break.

## Checkpoint after S24

The user works with phases 1 to 3 for about two weeks. Continue with S25 only when the user says so. If they still start their day from GitLab or the editor instead of from a ticket, the plan ends there with a good MR tracker.

## Phase checks

These are run by the user, or with the user, on the real machine after each release. The numbers are proposed targets, not measurements.

- **Phase 1:** a commit made in any terminal shows in `workpot list` within 5 seconds without a sync. After `kill -9` on the service, it is back without help. Over a normal day it stays under 1% average CPU (`ps -o time,etime`) and 100 MB resident memory (`ps -o rss`).
- **Phase 2:** for one working week, Workpot reports approvals and failures before the user opens GitLab. With the VPN off, it shows the last status and its age, not an error.
- **Phase 3:** for a real ticket that touches two repos, with worktrees created by git, `workpot ticket KEY` shows all MRs and worktrees, and `workpot finish KEY` removes the worktrees once the MRs are merged.
- **Phase 4:** a new Claude, Codex or Cursor session opened in a worktree of a ticket names its ticket, MRs and sibling repos without being told.

## Conventions

- **Baseline:** on 2026-12-24 every command under Verify passed on `master` at `f7f2e24`. A failure is therefore caused by the step, or by the environment.
- **This plan overrides `AGENTS.md`** where they disagree (macOS only, Tauri tray, tray UI rules) until S13 rewrites that file.
- **Public repo.** No company names, hosts, group paths or real ticket keys in code, tests, docs, commits or pull requests. Use `git.example.com`, `acme/platform` and `ABC-123`.
- **Logic lives in `workpot-core`.** The service exposes it; the CLI and MCP display results and send commands. Never compute the same status in two places.
- **Service crate:** `crates/workpot-service` holds protocol types, server, client, watcher and poller. There is one binary, `workpot`.
- **Runtime:** the service uses std threads and blocking I/O. Tokio is allowed only inside `workpot mcp`, because the MCP SDK needs it.
- **Protocol:** one JSON object per line. Request `{"protocol":1,"id":1,"method":"repos.list","params":{}}`; response `{"id":1,"result":…}` or `{"id":1,"error":{"code":"…","message":"…"}}`. A different `protocol` gets error code `unsupported_protocol` with the service version and what to do. New optional fields do not change the number; anything breaking does.
- **Clients never open SQLite** once S6 lands. Only `workpot serve` calls `AppState::open`.
- **Never hold a `Config` guard while running a process or the network.** `AppState::config()` returns a lock guard, and a waiting writer blocks new readers. Clone the `Config` first.
- **Errors:** library crates forbid `unwrap` and `expect` (clippy). Log every failure at `warn` or `error`; never drop a `Result` with `let _ =`.
- **Offline is normal:** a host that cannot be reached yields the last known data and its age, never a failed command.
- **Untrusted text:** MR titles, descriptions and branch names are written by other people. Never put them into a shell string, a script body or MCP instructions.
- **A new config key** is changed in five places together: `crates/workpot-core/src/domain/config.rs` (field, default, validation), `crates/workpot-core/src/infra/config_doc.rs`, `crates/workpot-core/src/infra/settings.template.toml`, `SETTINGS.md`, and a test in `crates/workpot-core/tests/config_doc_test.rs`.
- **A schema change** is a new `crates/workpot-core/src/infra/migrations/NNN_*.sql` plus a bump of `LATEST_SCHEMA_VERSION` in `migrations.rs`. Never edit an applied migration. There are no other users yet, so no migration notices are needed.
- **Tests:** Rust integration tests in `crates/<crate>/tests/*_test.rs` with real temporary git repos and the helpers in `crates/workpot-core/tests/common/`. No network and no real `gh` or `glab`: use the `RemoteApi` and `CommandRunner` fakes, or `WORKPOT_CLI_DIR` stubs. Wait on conditions with a deadline, not on fixed sleeps.
- **Commits and pull request titles** follow Conventional Commits. Fill in `.github/pull_request_template.md`. Feature pull requests do not touch `version` or `CHANGELOG.md`.
- **Docs:** a step that changes behaviour updates the matching page (`README.md`, `INSTALL.md`, `SETTINGS.md`, `docs/FEATURES.md`, `docs/sync.md`) in the same pull request.

## Verify

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace --all-targets`
- `bash scripts/sync-version.sh --check`

## Decisions made while planning

The user decided:

- The CLI starts the service by itself when it is not running.
- 0.0.9 is the last tray release.
- Phases 1 to 4 are in scope. Recipes and the VS Code extension are not.
- No issue tracker integration. A ticket is only a key found in branch names and MR titles.

The user decided on 2026-12-25:

- No sync deletes a clone by itself, whoever starts it. A host that cannot be reached is not a deleted repo. Only `workpot sync --prune-local` and `workpot sync remote --prune-local` delete the clones of repos that were deleted on their host, for that one run and with all safety checks. The setting `prune_removed` is gone.
- Ticket folders are out of scope for now. S22 (`workpot start`) and S26 (its MCP tool) are dropped, and there is no `tickets.root`. S23 (`workpot finish`) stays: it covers worktrees that the user created with git and that match a ticket.
- The current run goes through S20 and then stops.

The user decided on 2026-12-26:

- MRs that are assigned to the user count as well, as on GitLab's own page. An MR can have several roles at once (author, assignee, reviewer) and is still one entry.
- MRs from dependency bots (Renovate, Dependabot) are listed separately and never cause a notification. A dependency bot is an author whose user name contains `renovate` or `dependabot`, whatever the case; the host's bot flag is not enough, because a self-hosted Renovate can be a normal user. Other bots are treated like people.
- An own MR is `needs_you` as well when it needs a rebase, or when a pipeline that has to succeed was cancelled or waits for somebody to start a job.
- The user's own approval causes no "Approved" notification.
- Without any setup, Workpot polls the hosts of the repos in the catalog where `glab` or `gh` is logged in, plus the hosts of `[[remotes]]`. It never contacts a host without a login, nor a server that is neither GitLab nor GitHub (S18).

Chosen during planning; the user can still change them before the step starts:

- Two-crate split (`workpot-core`, `workpot-service`) with newline-delimited JSON and threads (S4).
- `workpot open` starts the editor from the CLI process, not from the service, so it keeps the user's shell environment (S6).
- Watching covers git metadata; edits that never touch git are caught by a 60 second poll of active projects (S10).
- The rules that turn MR facts into one of five statuses (S17).

## Deferred to implementation

- **GitLab query on real data.** Settled in S15: one GraphQL query returns everything. With 50 MRs per list its complexity is about 240, just below the 250 that GitLab allows a normal user by default, so S17 and S18 should not add fields without checking.
- **Homebrew cask to formula.** Settled in S12: `brew upgrade` cannot do it, so `INSTALL.md` documents a manual switch. Reasons are in `docs/distribution-strategy.md`.
- **Homebrew services on Linux.** Settled in S12: `keep_alive true` becomes `Restart=on-failure`, so a crash restarts the service and a clean stop does not.
- **CodeQL and SonarCloud settings.** Once JavaScript is gone (S13), the CodeQL setup or the SonarCloud project may need a change that only the repo admin can make.
- **Hooks and SSH from a background service.** A `git push` run by the service uses the service's `PATH` and SSH agent. Repos whose hooks need tools outside that `PATH` may fail. Decided in S7: documentation is enough, because git, hooks and `ssh` fail at once with their own message and the CLI adds a hint.
- **Linux arm64 binaries** are not built in S12. Add them if the user needs them.

### S1: Release 0.0.9 as the last tray version

status: done

#### Deliverable

A release pull request for 0.0.9. It ships what is already on `master` since `v0.0.8`: the macOS 27 click fix, the rebuild of catalogs that cannot be migrated, and dependency updates. This plan file is part of the same pull request.

#### Files

- `version`
- `CHANGELOG.md`
- `crates/workpot-core/Cargo.toml`
- `crates/workpot-cli/Cargo.toml`
- `src-tauri/Cargo.toml`
- `src-tauri/tauri.conf.json`
- `package.json`
- `Cargo.lock`
- `docs/plans/2026-12-24-feat-headless-core.md`

#### Done when

- `version` is `0.0.9`, and all manifests match it after `just version` (checked by `sync-version.sh --check`).
- `CHANGELOG.md` has a `## [0.0.9]` section with at least one bullet, which says that this is the last release with the tray app.

#### Out of scope

- Merging without the user's OK. The merge publishes the release.
- Merging open Dependabot pull requests.

### S2: Run the core and CLI tests on Linux in CI

status: done

#### Deliverable

A CI job on `ubuntu-latest` that runs `cargo test -p workpot-core -p workpot-cli --all-targets`. It comes early so that the service and watcher are tested on Linux while they are built. Today Linux runs only rustfmt and clippy for these crates; tests run only on macOS. Product or test code that assumes macOS is fixed, not skipped, unless the behaviour is macOS-only by design.

#### Files

- `.github/workflows/ci.yml`
- `CONTRIBUTING.md`
- `crates/workpot-core/tests/`
- `crates/workpot-cli/tests/`

#### Done when

- `ci.yml` has a Linux test job for both crates, with the same pinned actions, toolchain and Rust cache as the other jobs.
- That job is green on the pull request.
- Any new `#[cfg(target_os = "macos")]` in tests has a reason in a comment.

### S3: Move branch listing into the core

status: done

#### Deliverable

`workpot-core` lists branches with tracking kind, ahead/behind, checked-out and hidden flags, already sorted. The code moves out of `src-tauri/src/commands.rs`, from `remote_branch_short_name` to `list_branches_sync`, including `list_branches_prefer_catalog`, `list_branches_from_catalog` and `compare_branch_items`. The new entry point is `AppState::list_branches(path)`, which also applies the hidden flags that the tray command adds today. The tray command becomes a thin call that maps the result to its DTO, with the same JSON as before.

Behaviour to keep: prefer the persisted `branches` rows and fall back to git2 when there are none; order by local only, then local with remote, then remote only; newest tip first inside each group, then name.

#### Files

- `crates/workpot-core/src/services/branches.rs`
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/tests/branches_test.rs`
- `src-tauri/src/commands.rs`

#### Done when

- `src-tauri/src/commands.rs` contains no `git2` call for branch listing outside its tests.
- The branch tests that lived in `commands.rs` run against the core instead and pass.
- The frontend tests pass unchanged.

#### Out of scope

- Changing the sort order or the tray UI.

### S4: Add `workpot serve` with a versioned API on a Unix socket

status: done
risk: high

#### Deliverable

A new library crate, `crates/workpot-service`, and the command `workpot serve`. The crate has protocol types, a server, and a blocking client. This step offers three methods: `service.hello` (service version, protocol, pid, start time), `service.shutdown` and `repos.list`. The CLI commands still use the database directly until S6.

Rules:

- The protocol is one JSON object per line. Request `{"protocol":1,"id":1,"method":"…","params":{}}`; response `{"id":1,"result":…}` or `{"id":1,"error":{"code":"…","message":"…"}}`. An unknown `protocol` returns `unsupported_protocol` with the service version; an unknown method returns `unknown_method`. Malformed input closes only that connection. Limit a request line to 1 MiB.
- The socket is `workpot.sock` in the directory of the database, overridable with `WORKPOT_SOCKET`. The directory is `0700` and the socket `0600`.
- Unix socket paths are limited to about 104 bytes on macOS and 108 on Linux. Report a path that is too long with a clear message. Tests must use a short socket path under `/tmp`, because macOS temp directories are too long.
- One service per database: hold an exclusive lock on `workpot.lock` in the same directory (`std::fs::File::try_lock`). Only the lock holder may remove a stale socket. A plain `workpot serve` that finds the lock taken waits and takes over when it is released, so a supervised service does not restart in a loop. `workpot serve --autostart` exits with 0 instead.
- `workpot serve --stop` calls `service.shutdown`. SIGTERM and SIGINT shut down cleanly and remove the socket.
- `RepoRecord`, `GitState` and the other types that cross the API derive `Serialize` and `Deserialize`.

#### Files

- `Cargo.toml`
- `Cargo.lock`
- `crates/workpot-service/Cargo.toml`
- `crates/workpot-service/src/`
- `crates/workpot-service/tests/server_test.rs`
- `crates/workpot-core/src/domain/repo.rs`
- `crates/workpot-core/src/domain/git_state.rs`
- `crates/workpot-core/src/infra/paths.rs`
- `crates/workpot-cli/Cargo.toml`
- `crates/workpot-cli/src/main.rs`
- `scripts/sync-version.sh`
- `docs/releasing.md`
- `justfile`
- `.github/workflows/ci.yml`

#### Done when

- Tests cover: hello, `repos.list` from a seeded catalog, wrong protocol, unknown method, malformed line, socket mode `0600`, a stale socket after a crash, a second instance with and without `--autostart`, and clean shutdown.
- `scripts/sync-version.sh` writes and checks the version of the new crate, including path dependencies.
- CI and `justfile` commands that name `-p workpot-core -p workpot-cli` also name `-p workpot-service`.

#### Out of scope

- A TCP or loopback port, tokens, and Windows.

### S5: Offer every existing CLI operation through the service

status: done
risk: high

#### Deliverable

API methods for everything the CLI does today with `AppState`: repos (list, add, remove, convert, resolve), sync (full, local, remote), remotes (add, list, set, remove), clone, excludes, roots, tags, paths, and the list of remote repos that are not cloned. Also `repos.prepare_open`, which resolves an identifier, clones first when the source policy allows it and returns the folder and the `launch_cmd`; `repos.mark_opened`; and `db.reset`.

Rules:

- `resolve_repo_identifier` and its helpers move from `crates/workpot-cli/src/main.rs` to the core, with the same matching order (path, canonical path, alias, name, remote) and the same ambiguity message.
- Core errors map to stable error codes, one per `WorkpotError` variant the CLI treats specially: pin cap, sync cap, conversion preflight and failure, not found, invalid input. The CLI must be able to keep its exit codes and messages.
- One sync at a time: requests with the same scope join the running sync and receive its result; a different scope waits for its turn. The guard lives in the service, whoever asked.
- Listing stays fast during a sync. `run_sync_full`, `run_remote_catalog_sync`, `run_local_catalog_sync`, `clone_remote` and `run_repo_sync` hold a `Config` read guard while they run processes today; make them clone the `Config` first.
- `db.reset` waits for running requests, closes the database, deletes the files with `store::reset_database` and opens a fresh one.

#### Files

- `crates/workpot-service/src/`
- `crates/workpot-service/tests/methods_test.rs`
- `crates/workpot-service/tests/sync_test.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/src/services/resolve.rs`
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/services/repo_sync.rs`
- `crates/workpot-core/src/services/launch.rs`

#### Done when

- Each method has a test through the client, including its main error code.
- A test shows that two concurrent full syncs do one run and return the same summary (use `WORKPOT_TEST_LOCAL_CATALOG_SYNC_DELAY_MS`).
- A test shows that `repos.list` and a config write both finish while a slow sync runs.

#### Out of scope

- Switching the CLI over (S6) and new features (S7).

### S6: Turn the CLI into a client that starts the service

status: done
risk: high

#### Deliverable

Every CLI command talks to the service. Only `workpot serve` opens the database. Commands, output, exit codes and error messages stay as they are.

Rules:

- If the socket is missing or refuses the connection, the CLI starts its own executable as `serve --autostart`, detached in its own process group, with output going to `service.log` in the data directory. It then waits up to 5 seconds for `service.hello`. On failure it prints the reason and the log path. Start the log fresh when it is larger than 5 MB.
- Limit waiting only for connecting and for `service.hello`; a sync or clone may take minutes.
- When the service speaks another protocol version, print its version and how to restart it (`brew services restart workpot`, or `workpot serve --stop`), then exit with 1.
- `workpot open` calls `repos.prepare_open`, starts the editor from the CLI process, then calls `repos.mark_opened`. A launch failure still exits with 2.
- `settings init` and `settings --add-comments` keep editing the file directly, and `--help` and `--version` never start a service.
- `workpot db reset` uses `db.reset` when the service answers. When it does not, for example because the catalog is from a newer version, the command takes the lock and deletes the files itself.
- Relative paths are made absolute in the CLI, because the service has another working directory.

Test harness: the smoke tests run the real binary with a temporary `HOME`. Give each test its own short `WORKPOT_SOCKET` under `/tmp` and stop its service when the test ends, also on panic. A service inherits the environment of the command that started it, so a test that overrides `WORKPOT_CLI_DIR` must do so from its first command.

#### Files

- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/src/client.rs`
- `crates/workpot-cli/src/list_display.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `crates/workpot-cli/tests/common/mod.rs`
- `crates/workpot-service/src/`
- `docs/sync.md`
- `docs/FEATURES.md`

#### Done when

- Outside `serve`, `crates/workpot-cli/src` does not use `AppContext`, `AppState` or `store::open_pool`.
- The existing smoke tests pass with their original output assertions.
- New tests cover autostart, a second command reusing the same service, recovery after the service is killed, and the protocol mismatch message.
- No service process is left running after `cargo test`.

#### Out of scope

- Moving the tray to the API. It is removed in S13 and may keep opening the database until then.

### S7: Give the CLI the actions that only the tray has

status: done

#### Deliverable

New commands, each backed by an API method that calls existing core code:

- `workpot pin <repo>` and `workpot unpin <repo>`
- `workpot alias <repo> [<name>]`, clearing the alias when the name is left out
- `workpot note <repo> [<text>]`, clearing the note when the text is left out
- `workpot branch list <repo> [--all]`, `branch hide <repo> <branch>`, `branch unhide <repo> <branch>` and `branch switch <repo> <branch>`
- `workpot pull <repo> [--branch <b>]` and `workpot push <repo> [--branch <b>]`, using the current branch by default

`<repo>` accepts the same identifiers as `workpot open`. Validation of aliases and notes that lives in `src-tauri/src/commands.rs` (64 and 500 characters, trimming) moves into the core. Two pushes or pulls on the same repo do not run at the same time.

`branch switch` needs a safety check: `checkout_repo_branch` does a forced checkout, which can overwrite uncommitted changes. Refuse to switch when the worktree has uncommitted changes to tracked files, and say so.

#### Files

- `crates/workpot-core/src/services/org.rs`
- `crates/workpot-core/src/services/branch_checkout.rs`
- `crates/workpot-core/tests/org_test.rs`
- `crates/workpot-core/tests/branch_checkout_test.rs`
- `crates/workpot-service/src/`
- `crates/workpot-service/tests/methods_test.rs`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `docs/FEATURES.md`

#### Done when

- Each command has a smoke test for success and for its main failure: pin limit reached, alias too long, unknown branch, rejected push.
- A test shows that `branch switch` leaves uncommitted changes untouched and exits with an error.
- `docs/FEATURES.md` lists the commands.

### S8: Add `--json` output and `workpot status`

status: done

#### Deliverable

`--json` on `list` and `search`, and a new command, `workpot status`, with the same flag. The JSON is a documented contract: snake_case keys, a top-level object with `schema: 1`, Unix seconds for times, and `null` for unknown values.

- `list` and `search` return local repos in display order, with their section (pinned, dirty, recent, rest), and the repos that are not cloned.
- `status` shows whether the service runs, its version and uptime, the last and the running sync, counts of dirty, ahead and behind repos, repos with git errors, and problems the user should know about. `status` does not start a service; when none runs it says so and exits with 0.

`distribution_contract.rs` forbids `serde_json` in the dependencies of `workpot-cli`. Keep that test: serialise in `workpot-service` and print the string.

#### Files

- `crates/workpot-service/src/`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/src/list_display.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `docs/json-output.md`
- `README.md`

#### Done when

- Smoke tests parse the JSON of all three commands and check the keys that `docs/json-output.md` documents.
- Text output of `list` and `search` is unchanged.
- `workpot status` works with and without a running service.

### S9: Publish live events

status: done

#### Deliverable

The API method `events.subscribe` turns a connection into a stream of events, one JSON object per line. Events: `repo.added`, `repo.removed`, `repo.changed`, `branch.changed`, `worktree.changed`, `sync.started` and `sync.finished`. Each has a sequence number, a time and the repo path, but no full record: clients read the current state afterwards.

Rules:

- Emit an event only when the stored data really changed; a refresh that finds the same state emits nothing. Compare before and after inside the core persist functions, so every caller gets this.
- A slow subscriber must not block the service: give each a bounded queue. On overflow, drop the queue and send `events.lost`, which tells the client to read everything again.
- Send a heartbeat every 30 seconds so that dead connections are noticed and cleaned up.

#### Files

- `crates/workpot-core/src/domain/change.rs`
- `crates/workpot-core/src/domain/mod.rs`
- `crates/workpot-core/src/services/git_state.rs`
- `crates/workpot-core/src/services/local_catalog_sync.rs`
- `crates/workpot-core/src/services/catalog.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-service/src/`
- `crates/workpot-service/tests/events_test.rs`
- `docs/api.md`

#### Done when

- Tests cover: an event for a changed branch, no event for an unchanged refresh, two subscribers, a stalled subscriber that gets `events.lost`, and cleanup after a disconnect.
- `docs/api.md` describes the protocol, the version rule, all methods and all events.

### S10: Keep the catalog current in the background

status: done
risk: high

#### Deliverable

The service notices git activity in active projects within seconds and refreshes everything else rarely.

- **Active** means pinned, or opened within `service.active_days` (default 14).
- For active projects, watch git metadata with `notify` and `notify-debouncer-full`: `HEAD`, `index`, `packed-refs`, `refs/` and `worktrees/` in the common git directory. Do not watch whole working trees: on Linux each directory costs a watch. Ignore `*.lock` and `objects/`.
- After a 500 ms debounce, refresh only the affected location, without a fetch: git state, branches and worktrees. The refresh must not trigger itself; check that reading status does not rewrite the index.
- Poll the git state of active projects every `service.active_refresh_seconds` (default 60) to catch edits that never touch git metadata.
- Run a full sync, with fetch, every `service.full_sync_minutes` (default 30). It goes through the single-sync guard and respects `remote_sync_ttl_minutes`. Setting it to 0 turns it off.
- If the system's watch limit is reached (`notify::ErrorKind::MaxFilesWatch`), log it once, fall back to polling for the remaining projects and show it in `workpot status`.
- Update the watched set when a pin, an open or a sync changes which projects are active.
- After the machine wakes up, run overdue work once, not once per missed interval.

Current versions on crates.io are `notify` 9 and `notify-debouncer-full` 0.8; the versions in `AGENTS.md` are outdated.

#### Files

- `crates/workpot-service/Cargo.toml`
- `crates/workpot-service/src/watch.rs`
- `crates/workpot-service/src/scheduler.rs`
- `crates/workpot-service/tests/watch_test.rs`
- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/infra/settings.template.toml`
- `crates/workpot-core/src/services/git_state.rs`
- `crates/workpot-core/src/services/local_catalog_sync.rs`
- `crates/workpot-core/tests/config_doc_test.rs`
- `SETTINGS.md`
- `docs/sync.md`

#### Done when

- A test commits in an active repo and sees `repo.changed` and the new state from `repos.list` within 5 seconds, without a sync. Another does the same in a linked worktree.
- A test shows that an idle active repo causes no refresh loop.
- Tests cover the change of the watched set after a pin, and the polling fallback through an injected watcher error.
- The three new keys are documented, validated and have defaults.

#### Out of scope

- Watching the watch roots for new clones. The full sync finds them.

### S11: Reload the configuration when the file changes

status: done

#### Deliverable

The service watches the directory of `config.toml`, because editors and Workpot itself replace the file instead of writing into it. A valid change is applied at once, including the timers and the watched set from S10. A broken file keeps the last valid configuration, logs a warning, and shows the error in `workpot status` until the file is fixed. New events: `config.changed` and `config.invalid`.

If the file is broken when the service starts, there is no last valid version: the service fails to start with the parse error, as `AppState::open` does today, and the CLI prints that error.

Changes that the service writes itself (`roots add`, `excludes remove`, `remotes set`) must not lose an edit the user made at the same time: read the file again right before writing.

#### Files

- `crates/workpot-service/src/`
- `crates/workpot-service/tests/config_reload_test.rs`
- `crates/workpot-core/src/services/roots.rs`
- `crates/workpot-core/src/services/remotes.rs`
- `crates/workpot-core/src/services/excludes.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/tests/roots_test.rs`
- `SETTINGS.md`
- `docs/api.md`

#### Done when

- Tests cover: a valid edit applied without a restart, a broken edit that keeps the old values and reports the error, recovery after the fix, and an edit made by replacing the file.
- A test shows that a manual edit followed by `roots.add` keeps both changes.

### S12: Release the CLI as tarballs and a Homebrew formula

status: done
risk: high

#### Deliverable

`release.yml` builds the `workpot` binary for `aarch64-apple-darwin` and `x86_64-unknown-linux-gnu` and publishes `workpot-<version>-<target>.tar.gz`, each with a `.sha256` file. It no longer builds the app bundle. The Homebrew tap gets a formula with a service block instead of the cask. Nothing is published by merging this step; the first real run is S14.

- `docs/homebrew-tap-files/Formula/workpot.rb` is the template: `on_macos` and `on_linux` URLs and checksums, `bin.install`, a version test, and a `service do` block that runs `opt_bin/"workpot"` with `serve`, `keep_alive true`, `environment_variables PATH: std_service_path_env`, and log paths. `keep_alive true` is safe because a second `workpot serve` waits for the lock (S4).
- The `tap-update` job writes the full formula from the template, removes `Casks/workpot.rb` and updates the tap's `README.md`, in one commit. It keeps using `HOMEBREW_TAP_TOKEN`.
- Pull requests use no macOS runner (decided on 2026-12-24), so they do not run the release workflow; they test its scripts. A dry run started by hand on the branch (`gh workflow run release.yml --ref <branch> -f tag=v0.0.0-smoke -f dry_run=true`) builds both targets, checks the artifact names and checksums, and rehearses the tap update on a copy.
- `INSTALL.md` explains the switch from the cask: `brew uninstall --cask workpot`, then `brew install rubenlr/workpot/workpot` and `brew services start workpot`. Warn against `--zap`, which deletes the catalog and the settings.
- `docs/distribution-strategy.md` records the new decision and keeps the old ones as history.

#### Files

- `.github/workflows/release.yml`
- `.github/workflows/release-publish.yml`
- `docs/homebrew-tap-files/Formula/workpot.rb`
- `docs/homebrew-tap-files/Casks/workpot.rb`
- `docs/homebrew-tap-files/README.md`
- `docs/distribution-strategy.md`
- `docs/releasing.md`
- `INSTALL.md`
- `crates/workpot-cli/tests/distribution_contract.rs`

#### Done when

- A dry run started by hand on the branch is green and produces exactly two tarballs and two checksum files.
- `distribution_contract.rs` checks the new artifact names, the formula's service block and the absence of the cask.
- `docs/releasing.md` describes the new artifacts and contains no reference to `Workpot.app`.

#### Out of scope

- Signing, notarisation, arm64 Linux, and pushing to the tap by hand.

### Extra step between S12 and S13: Delete clones only when asked

status: done
risk: high

#### Deliverable

`workpot sync --prune-local` and `workpot sync remote --prune-local` delete, for that run only, the local clones whose repo was deleted on its host. No other sync deletes a clone: not the timed one, not a plain `workpot sync`, not the tray. The setting `prune_removed` is removed; an old `config.toml` that has it keeps working and deletes nothing.

- The option is a parameter of the API methods `sync.full` and `sync.remote`. It defaults to false and is never stored. A sync that may delete and one that may not never answer for each other.
- A running service that does not know the option ignores it. The CLI notices and fails with a clear message.
- The output lists every deleted path, and every kept path with the reason.

#### Done when

- Tests show that full, remote and timed syncs delete nothing without the option, and that a run with it deletes the clone of a deleted repo.
- Tests show that nothing is deleted when the host is unreachable, times out, answers 401, 403 or 5xx, has no login, or gives an incomplete or empty listing.

### S13: Remove Tauri, Svelte and the JavaScript tooling

status: done
risk: high

#### Deliverable

The repo contains only the Rust crates, their docs and scripts. `v0.0.9` stays as the last tray version. The catalog keeps its tags, pins and notes; there is no schema change.

- Delete `src-tauri`, `src`, `.storybook` and all Node files. Remove the crate from the workspace and `Cargo.lock`.
- `scripts/sync-version.sh` works without Node and without the deleted manifests. It uses `node` today, also to read `cargo metadata`.
- CI: remove the Storybook, frontend and Tauri parts. Run the tests of all crates on Linux; pull requests use no macOS runner (decided on 2026-12-24, because GitHub often had none free), so run the tests on a Mac by hand. Coverage and SonarCloud read only the Rust report.
- `justfile`, `lefthook.yml` and `.github/dependabot.yml`: remove the frontend parts, and keep recipes such as `just test`, `just pre` and `just version` working. `.claude/skills/recipe-github` and `scripts/recipe-github` lose their pnpm parts.
- Remove core code that only the tray used, after checking with a search: for example `has_stale_dirty`, `flat_tray_ordered` if nothing uses it, and the persisted-pin-order API if no command needs it. Leave the display settings alone; S28 moves them.
- Rewrite `AGENTS.md`, `README.md`, `CONTRIBUTING.md`, `docs/FEATURES.md`, `docs/sync.md` and `SETTINGS.md` for a headless service on macOS and Linux. Leave `.planning/` as history.

#### Files

- `src-tauri/`
- `src/`
- `.storybook/`
- `package.json`
- `pnpm-lock.yaml`
- `pnpm-workspace.yaml`
- `eslint.config.js`
- `prettier.config.js`
- `stylelint.config.js`
- `svelte.config.js`
- `tailwind.config.js`
- `tsconfig.json`
- `vite.config.ts`
- `vite-esbuild-target.ts`
- `vitest.config.ts`
- `.prettierignore`
- `.stylelintignore`
- `.gitignore`
- `Cargo.toml`
- `Cargo.lock`
- `.github/`
- `.claude/skills/recipe-github/`
- `scripts/`
- `justfile`
- `lefthook.yml`
- `crates/workpot-core/src/`
- `crates/workpot-core/tests/`
- `crates/workpot-cli/tests/distribution_contract.rs`
- `AGENTS.md`
- `README.md`
- `CONTRIBUTING.md`
- `SETTINGS.md`
- `docs/`

#### Done when

- Outside `.planning/`, `CHANGELOG.md`, `docs/plans/` and `docs/distribution-strategy.md`, a search for `tauri`, `svelte`, `storybook`, `pnpm` and `src-tauri` finds nothing.
- The CI jobs are green, including SonarCloud and CodeQL, and `cargo test --workspace --all-targets` passes on macOS. If one of them needs an admin setting, stop and tell the user which one.
- `AGENTS.md` describes the service, its crates and the rules in the Conventions section of this plan that outlive it.

#### Out of scope

- New features, and changes to the database schema.

### S14: Release 0.1.0, the headless service

status: done

#### Deliverable

A release pull request for 0.1.0: the service, the CLI as its client, background updates, JSON output and the formula, without the tray app.

#### Files

- `version`
- `CHANGELOG.md`
- `crates/workpot-core/Cargo.toml`
- `crates/workpot-service/Cargo.toml`
- `crates/workpot-cli/Cargo.toml`
- `Cargo.lock`

#### Done when

- `version` is `0.1.0` and all manifests match it.
- `CHANGELOG.md` has a `## [0.1.0]` section that names the removed tray, the new install steps with the warning about `--zap`, and the new commands.

#### Out of scope

- Merging without the user's OK. After the release, run the phase 1 check with the user before starting S15.

### S15: Read merge requests from GitLab

status: done

#### Deliverable

`RemoteApi::open_merge_requests` returns the open MRs that the logged-in user wrote, is assigned to or is asked to review on a host, and `RemoteApi::merge_request_outcome` the final state of one MR. Both take a `RemoteHost` (provider and host name), which `RemoteSource::remote_host` gives. This step implements GitLab through `glab api graphql --hostname <host>`; GitHub follows in S16.

`MergeRequestInfo` holds: host with provider, target project path and URL, number (`iid`), title, web URL, state, draft, source branch, source project (differs from the target for forks, missing when deleted), head commit, author with the host's bot flag, roles, approval, whether changes were requested, own review state, pipeline state, merge status, conflicts, `updated_at` and `merged_at`. `None` means that the host did not say; an unknown value is kept in an `Other` variant.

As built:

- One call reads all three lists. Each list has its own cursor, and a list that is complete is not asked for again. At most 10 pages of 50 are read.
- `OpenMergeRequests::incomplete` gives the reason when MRs can be missing or facts were not read: the page limit, GraphQL errors beside the data, or an entry that could not be read. Fields that the host does not have do not count. A failed call is an error, also on a later page.
- GitLab rejects a whole query for one field that it does not know. The query is then repeated without the optional fields that it names, and those facts stay unknown.
- `approved` is true also when no approval is needed, and it can be true while some are left. So the flag, the required and missing numbers, and the people who approved are kept apart. Only `Approval::is_given` says that somebody has approved.
- `conflicts` is false until GitLab has checked the branch; that is unknown here.
- A pipeline in the state "manual" is neither a success nor a failure.
- `PipelineState::Absent` means that the user can see no pipeline for the head commit, which is also so right after a push. It does not mean "passed".
- While GitLab merges an MR (`locked`), it is not in the lists. Its final state is then `MergeRequestState::Merging`.
- An unknown project gives HTTP 200 and null, which is `RemoteError::NotFound` for a logged-in user: deleted, moved or access lost, but not closed. Without a login it is `NotAuthenticated`.
- `RemoteError::Unreachable` and `RemoteError::RateLimited` are new, because neither means a missing login: `glab` renews its login first and can fail there without a VPN, or with HTTP 429.
- A failure while `glab` renews its login is never "not found", also with HTTP 404, because the host was not asked about the repo.
- Error texts of `gh` and `glab` pass through `safe_text`, which masks passwords and tokens, before they are logged, stored or sent to a client.

#### Files

- `crates/workpot-core/src/domain/merge_request.rs`
- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/domain/mod.rs`
- `crates/workpot-core/src/infra/remote_provider.rs`
- `crates/workpot-core/src/infra/remote_provider/cli_text.rs`
- `crates/workpot-core/src/infra/remote_provider/graphql.rs`
- `crates/workpot-core/src/infra/remote_provider/gitlab_mrs.rs`
- `crates/workpot-core/src/services/remote_catalog_sync.rs`
- `crates/workpot-core/tests/gitlab_mrs_test.rs`

#### Done when

- Tests with invented JSON cover: authored, assigned and review-requested MRs, one with several roles, a fork, a draft, a failed pipeline, no pipeline, missing approval fields, two pages, an incomplete answer, a GraphQL error with HTTP 200, a missing `glab`, a missing login, no connection and a rate limit.
- The final state of a merged and of a closed MR can be read by project and number.
- All existing `RemoteApi` fakes compile.

#### Out of scope

- Storing MRs, and any write to GitLab.

### S16: Read pull requests from GitHub

status: done

#### Deliverable

The same trait methods work for GitHub through `gh api graphql --hostname <host>`, and fill the same `MergeRequestInfo` type: host, project, number, title, URL, state, draft, source branch and repo, head commit, role, approval state, own review state, pipeline state, merge blockers and times. Search for open pull requests with `author:@me`, `assignee:@me` and `review-requested:@me`.

Useful `PullRequest` fields are `isDraft`, `reviewDecision` (`APPROVED`, `CHANGES_REQUESTED`, `REVIEW_REQUIRED` or null), `mergeable` (`MERGEABLE`, `CONFLICTING`, `UNKNOWN`), `mergeStateStatus`, `statusCheckRollup.state` (`ERROR`, `EXPECTED`, `FAILURE`, `PENDING`, `SUCCESS`), `headRefName`, `headRefOid`, `headRepository` and `isCrossRepository`. `headRepository` is null when a fork was deleted. A null `reviewDecision` means that the repo requires no review, which is not the same as "not approved".

The bot flag comes from the author's `__typename` (`Bot`). Dependabot's login is `dependabot` or `dependabot[bot]`; the name rule of S15 matches both. `infra/remote_provider/graphql.rs` from S15 sends the query and reads the answer.

As built:

- One call runs four searches, each with pages of its own: `author:@me`, `assignee:@me`, `review-requested:@me` and `reviewed-by:@me`. With 50 pull requests per search it costs 4 of the 5000 points that a user has per hour, so 160 per hour when S18 polls every 90 seconds. Since S17 it also reads the discussions, which makes it 6 points and 240 per hour. At most 10 pages are read, which stays below the 1000 results that a search can give.
- Pull requests in archived repos are left out (`archived:false`), as on GitHub's own page. They are read-only there.
- A reviewer who has reviewed drops out of `review-requested`. `reviewed-by` brings them back until the merge, as on GitLab. That search also finds pull requests on which the user only commented, asked or not; their own review is `Reviewed`, which is no approval.
- `review-requested` includes requests to a team of the user. They count like a request in person, because GitHub shows them on the same page and drops them after one review. Both review searches leave out what the user wrote, since a team can be asked to review a pull request of one of its members.
- The own review is the user's last approval, request for changes or dismissed verdict; a later comment does not change it. While a review is requested it is `Unreviewed`, or `Started`, whatever came before. A dismissed verdict is `Unapproved`.
- `approved_by` and `changes_requested` count only people who may push, because in a public repo everybody can approve. A null `reviewDecision` means that no approval is required, also when somebody has approved.
- A request for changes ends when the same person is asked for a new review, unless `reviewDecision` still says `CHANGES_REQUESTED`.
- `OpenMergeRequests::incomplete` is set as well when a search counted more than it gave, also on an earlier page, and when GitHub hides pull requests, for example of an organisation with single sign-on that the login has not passed.
- An error makes nulls unclear only in the entries that its `path` can mean.
- The index of a search can be behind. A pull request that is merged or closed by now is left out.
- GitHub reports a used up rate limit with HTTP 200 as well; that is `RateLimited`.
- GitLab and GitHub share the reading of pages in `mr_lists.rs`. What each host is asked for is in `mr_queries.rs` and the `.graphql` files.

#### Files

- `crates/workpot-core/src/domain/merge_request.rs`
- `crates/workpot-core/src/infra/remote_provider.rs`
- `crates/workpot-core/src/infra/remote_provider/github_mrs.rs`
- `crates/workpot-core/src/infra/remote_provider/gitlab_mrs.rs`
- `crates/workpot-core/src/infra/remote_provider/graphql.rs`
- `crates/workpot-core/src/infra/remote_provider/mr_lists.rs`
- `crates/workpot-core/src/infra/remote_provider/mr_queries.rs`
- `crates/workpot-core/src/infra/remote_provider/*.graphql`
- `crates/workpot-core/tests/github_mrs_test.rs`
- `crates/workpot-core/tests/gitlab_mrs_test.rs`
- `crates/workpot-core/tests/mr_parity_test.rs`
- `crates/workpot-core/tests/mr_hosts/`

#### Done when

- Tests with anonymised JSON cover: authored, assigned and review-requested pull requests, a fork, a deleted fork, a draft, failing checks, no checks, a null `reviewDecision`, two pages, and a missing login.
- GitHub and GitLab fixtures that describe the same situation give the same `MergeRequestInfo`, apart from identity fields.

### S17: Store MRs, match them to worktrees and derive one status

status: done

risk: high

#### Deliverable

Migration `004_merge_requests.sql` adds two tables: `merge_requests`, with primary key host, project path and number, all fields of `MergeRequestInfo` (the author's name and bot flag included) and `fetched_at`; and `mr_hosts`, with the last success, the last error and the next attempt per host. MRs belong to projects, not folders, so an MR in a repo that is not cloned is stored as well.

**Status**, derived in the core, never stored. An assignee counts like the author. The first rule that matches wins:

| Status      | If the user is the author or an assignee                                       | If the user is only a reviewer                                                                       |
| ----------- | ------------------------------------------------------------------------------ | ---------------------------------------------------------------------------------------------------- |
| `draft`     | The MR is a draft                                                              | The MR is a draft                                                                                    |
| `failing`   | The pipeline failed, or the branch has conflicts                               | Not used                                                                                             |
| `needs_you` | Changes requested, blocking discussions, rebase needed, required pipeline idle | The user's review is still missing (`UNREVIEWED`, `REVIEW_STARTED`, `UNAPPROVED`, or GitHub request) |
| `ready`     | Approved, or no approval needed, and the host reports nothing blocking a merge | Not used                                                                                             |
| `waiting`   | Everything else, unknown values included                                       | Everything else                                                                                      |

**Where GitHub differs from GitLab** (`mr_parity_test.rs` compares both hosts):

- GitHub does not say why a merge is blocked, unless it is the review. Failed or running checks and open discussions all give `MergeStatus::Other("BLOCKED")`. So Workpot reads whether the first 50 review threads are resolved. A pull request that GitHub does not want to merge and that has an unresolved thread is `needs_you`, as on GitLab. When there are more than 50 and those are resolved, it is unknown and not "none".
- How many approvals are required or left is unknown, except that none are when `approved` is true and `required` is 0.
- `MergeStatus::Mergeable` also comes with failed or running checks that are not required. Failing goes first in the table; checks that still run do not prevent `ready`, as on GitLab.
- Cancelled checks count as failed on GitHub. `Canceled`, `Skipped` and `Manual` never occur there.
- `Checking` with unknown conflicts is common: GitHub starts to check only when it is asked, and the next poll has the answer. On GitLab it can stay for longer. The rule for it is below.

**A host that is still checking** does not change the status. As long as the head commit is the same, the last known merge status and conflicts stay. A new head commit resets them, so nothing is ever `ready` because of facts about another commit. When the target branch has moved on, the last known values stay as well: GitHub has the answer at the next poll, and the user finds out at the latest when they open the MR. The other way round, every push to a busy target branch would take `ready` away from all MRs for a while. Facts that are newer than the kept merge status win over it, for example a withdrawn approval or a failed pipeline.

**Matching** an MR to a worktree: the normalised source project URL is one of the project's remotes (`project_remotes`, forks included), and the source branch is checked out in the location or in one of its linked worktrees. When a fork is not among the remotes, match by the target project if the checked-out commit is the MR's head commit. Reuse the URL normalisation in `domain/project_identity.rs`.

When an open MR is missing from a complete answer, read its final state once and keep the row as merged or closed. An incomplete answer (`OpenMergeRequests::is_complete`) or an error changes no row. For an MR that is missing from a complete answer, `Merging` means to keep the row and ask again at the next poll; `Open` means that it no longer concerns the user, for example because the review request was withdrawn; and `NotFound` means that it is gone or hidden, so the row must not stay open.

- `Open` is not final on GitHub. The index of a search can be some seconds behind, so a new pull request can be missing from a complete answer. Take it back when a later poll finds it. A pull request in a repo that was archived also stays `Open`.
- An answer can stay incomplete for good, for example when one organisation of the user wants a single sign-on. `Merged` and `Closed` are certain in any case, so the final state may also be read for an MR that is missing from an incomplete answer; only `Open` and `NotFound` must then change nothing.

As built:

- `AppState::refresh_merge_requests(host, wanted)` asks one host and stores the answer in one transaction, then looks up the missing MRs one by one, each in a transaction of its own. No lock is held during a request. The missing ones are worked out again with every answer, so a crash in between leaves nothing to repair.
- At most 20 MRs are looked up per answer. The others keep their row, and those that wait longest come first next time. In an incomplete answer, one that was looked up less than 10 minutes ago is left out.
- MRs that an incomplete answer does have are stored like any other, because an answer can stay incomplete for good. A fact that is `None` in an incomplete answer keeps its last value for the same head commit. In a complete answer, `None` counts, so an approval that the host no longer tells about gives no `ready`. A new open discussion ends a kept `Mergeable`.
- `Open` and `NotFound` set `dropped`. Such a row is not listed, and is used again when the MR comes back, so that the same review request is no news twice. It is deleted after 30 days. Until then, one that the user wrote or is assigned to is looked up again, at most every 10 minutes: the host can have been behind, or another login was used for a while, and S23 has to know about the merge. After a change of the login, the assignments are forgotten, so only those that the user wrote are looked up.
- Merged and closed MRs are kept for 180 days, which `workpot finish` (S23) needs. Their head commit is the one of the last answer that had them open. Commits pushed after that are not known.
- When the login on a host is another one, the open MRs of the former user are dropped and all roles forgotten. The first answer for a login is marked as the baseline. What shows up in the first complete answer that a login ever gets is a change, but no news.
- It returns the changes: the MR as it is now, the old and the new status, and what is news (approved, pipeline failed, review requested). `fetched_at` and `updated_at` alone are no change. "Approved" means that the MR has all approvals that it needs and that somebody gave one.
- Unknown values are stored as `other:<value>`, and a name that this version does not know is read as `Other`.
- `AppState::merge_requests()` gives every MR with its status and checkouts. It takes about 0.07 s with 1000 repos, 100,000 branches and 200 MRs. Matching follows the text above, with some additions. Ports, the case of the path, and `ssh.github.com` do not matter. The catalog does not know which remote of a clone has which URL. So when a fork and its target are both among the remotes and any clone has fetched a branch of that name, the checked out commit, or a remote-tracking branch of that name in the same clone, has to be at the head commit. An MR without a fork matches by the name alone, also in the clone of a fork, because many projects have mirrors as remotes. For a fork, the target branch in a repo of the target project never matches (`target_branch` is stored for this; the GitLab query gets the URL of the target project from the one of the MR instead, so it does not cost more), and for a fork without a remote neither does a branch that the project itself has: after a fast-forward merge they are at the head commit, and S23 must not take them for a finished worktree. One case is left: a branch of the project with the same name and the same head commit as the one of an unknown fork does match, because it looks just like the own fork behind a host alias of SSH. A project that is in no remote, because it was renamed or because of a host alias of SSH, matches by branch and head commit.
- `AppState::catalog_remote_hosts()` lists the hosts in the remotes, for S18.
- `mr_hosts` also has the login, why the last answer was incomplete, and the time of the last error.

#### Files

- `crates/workpot-core/src/infra/migrations/004_merge_requests.sql`
- `crates/workpot-core/src/infra/migrations.rs`
- `crates/workpot-core/src/services/merge_requests.rs`
- `crates/workpot-core/src/services/mr_status.rs`
- `crates/workpot-core/src/services/mr_store.rs`
- `crates/workpot-core/src/services/mr_matching.rs`
- `crates/workpot-core/src/domain/merge_request.rs`
- `crates/workpot-core/src/infra/remote_provider/` (review threads of GitHub, target branch)
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/tests/merge_requests_test.rs`
- `crates/workpot-core/tests/mr_status_test.rs`
- `crates/workpot-core/tests/mr_matching_test.rs`
- `crates/workpot-core/tests/mr_parity_test.rs`
- `crates/workpot-core/tests/bootstrap_test.rs`
- `docs/sync.md`

#### Done when

- A version 3 catalog migrates to version 4 with its repos, tags, pins and notes intact, and a fresh catalog has the same schema.
- A table test covers every cell of the status table, the order of the rules, and an assignee.
- Matching tests cover: a normal checkout, a linked worktree, a bare layout, SSH and HTTPS remotes, a fork with and without a remote, and two repos with the same branch name.
- Tests cover merged, closed, incomplete and failed answers.

### S18: Poll MRs and add `workpot mrs`

status: done

#### Deliverable

The service polls every host where `glab` or `gh` is logged in and that is the host of a repo in the catalog (`AppState::catalog_remote_hosts`) or of a configured `[[remotes]]`, every `merge_requests.poll_seconds` (default 90, minimum 30; 0 turns polling off). This needs no setup. A host without a login is never contacted, nor is a server that is neither GitLab nor GitHub: ask the CLIs which logins they have, without a request to the host. `workpot mrs` lists the open MRs, those that need the user first, with status, reference, title, repo, matched worktree and age. `workpot mrs --json` follows the rules in `docs/json-output.md`, and `workpot mrs --refresh` polls at once.

- MRs from dependency bots have their own section after the others, and a field in the JSON tells them apart.
- After a failure, a rate limit included, double the wait per host up to 15 minutes, and return to normal after a success. One host does not delay another. Log the first failure at `warn` and repeats at `debug`.
- While a host is unreachable, show the stored MRs with their age and one line about the host, and exit with 0. The same goes for a missing CLI or login, with a hint on how to fix it.
- Emit `mr.changed` when a stored fact that affects the status or the display changes, with the old and the new status. Do not emit it for a new `fetched_at`.
- `workpot list` shows the MR reference and status next to a matched checkout, in text and JSON. `workpot status` shows each host's last success.
- Without a host to poll, `workpot mrs` explains how to log in with `glab auth login` or `gh auth login`.
- Strip control characters from titles before printing them.

As built:

- `mr_poller.rs` has one thread that tells which hosts are due, and one thread per host that is being asked. No host is asked twice at the same time; `mrs.refresh` joins a poll that runs. A poll gives way to `db.reset` and to the end of the service, and that is no failure.
- `mr_poller::announce` is the one place that sees each `HostRefresh`, `is_baseline` and `news` included, after everything is stored. S19 hooks in there. A change of an MR that was not listed before and is not listed after gives no event.
- `AppState::find_login` asks for a login before each poll, with `gh config get user` and `glab config get token`. Both read only local files and the keychain. `auth status` and `gh auth token` can contact the host. `glab` keeps the name of the user after a logout, so only its token tells. For a host that is neither public nor configured, both CLIs are asked.
- A token in a variable counts only for the host in `GITLAB_HOST` or `GH_HOST`, if there is one. `glab` itself would send it to gitlab.com as well.
- Hosts without a login are looked at every 5 minutes. A login that the host rejects is tried again after at most 5 minutes, all other failures after at most 15. The first wait is twice the time between polls.
- `mr_hosts.last_error_kind` (migration 005) lets a service that starts know that a host limits the requests. A limit that comes while missing MRs are looked up counts as well, but does not survive a restart.
- `--refresh` skips every wait but that of a rate limit. It also polls when `poll_seconds` is 0.
- After the machine has started or was asleep, polls wait a minute for the network, as the sync does.
- `gh` and `glab` are also looked for in the shims of `mise` and in Linuxbrew. Their telemetry is off for all calls of Workpot.
- The order is: bots last, then needs you, failing, ready, waiting, draft, then the latest change.
- `printable` also removes the characters that change the direction of text.
- Which checkout belongs to an MR can change without `mr.changed`; `docs/api.md` says which events to listen to.
- The tests of the command are in `mrs_test.rs` and not in `cli_smoke.rs`.

#### Files

- `crates/workpot-service/src/mr_poller.rs`
- `crates/workpot-service/src/`
- `crates/workpot-service/tests/mr_poller_test.rs`
- `crates/workpot-core/src/infra/migrations/005_mr_host_failure.sql`
- `crates/workpot-core/src/infra/remote_provider.rs`
- `crates/workpot-core/src/services/mr_hosts.rs`
- `crates/workpot-core/tests/mr_login_test.rs`
- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/infra/settings.template.toml`
- `crates/workpot-core/tests/config_doc_test.rs`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/src/mr_display.rs`
- `crates/workpot-cli/src/list_display.rs`
- `crates/workpot-cli/tests/mrs_test.rs`
- `SETTINGS.md`
- `docs/api.md`
- `docs/json-output.md`
- `docs/FEATURES.md`
- `docs/sync.md`

#### Done when

- Tests with an injected clock and a fake provider cover: normal polling, growing waits, recovery, and two hosts of which one is down.
- A smoke test with a failing `glab` stub shows stored MRs with their age and exit code 0.
- A test shows that an unchanged poll emits no event and that a new approval emits one.
- A test shows MRs from dependency bots in their own section and marked in the JSON.

### S19: Send desktop notifications

status: done

#### Deliverable

The service sends a notification when one of the user's own MRs is approved, when its pipeline fails, and when a review is requested from the user. macOS uses `osascript`, Linux uses `notify-send`; no new dependency.

- MR titles are untrusted. On macOS pass the text as arguments to an `on run argv` script, never inside the script. On Linux pass it as arguments after `--`, and escape markup in the body.
- Notify on a change only. The first successful poll of a host sets the baseline and sends nothing. A restart does not repeat notifications, and changes found after being offline are sent once.
- An MR from a dependency bot never causes a notification.
- More than three notifications from one poll become one summary.
- `notifications.enabled` (default true) turns them off. A missing or failing notifier is logged once, shown in `workpot status`, and never stops polling.

As built:

- `infra/desktop.rs` in the core runs `osascript` or `notify-send`, with the text as arguments after `--` and a limit of 10 seconds. `notify-send` also turns backslash escapes of the body into characters, so backslashes are doubled before the markup is escaped.
- `notify_user.rs` in the service decides what the user is told, and shows it on a thread of its own. So a program that hangs holds up no poll and no `db.reset`. When the service stops, what is left gets half a second.
- Only `serve` gives the server a notifier. A server in a test has none, and with `WORKPOT_CLI_DIR` the programs are looked for in that folder only, as `gh` and `glab` are.
- "Approved" and "pipeline failed" are told about MRs that the user wrote or is assigned to, "review requested" to reviewers. The summary counts per answer of one host.
- An attempt that fails is not repeated. After one that did not end in time, the others that wait are left out. News are lost when the service is killed between storing and showing them.
- `workpot status` has the line only when the last attempt failed, outside of `problems`, because a server without a desktop is fine. `osascript` also succeeds when the system blocks the notification, so nobody can tell.
- Migration 006 stores what was known last about approval, pipeline and review. An answer with gaps made the same fact news again with the next one (found in the review; the code was from S17).
- An MR that cannot be looked up no longer keeps the ones after it from being looked up, and the first such failure is a warning.
- Not in the core tests: the real `osascript` and `notify-send`. `workpot list` takes about 0.1 s with 1000 repos and 200 MRs, of which `mrs.list` is 0.08 s (release build, M-series Mac).

#### Files

- `crates/workpot-service/src/notify_user.rs`
- `crates/workpot-core/src/infra/desktop.rs`
- `crates/workpot-core/src/infra/migrations/006_mr_last_known.sql`
- `crates/workpot-core/src/services/merge_requests.rs`
- `crates/workpot-service/src/mr_poller.rs`
- `crates/workpot-service/tests/notifications_test.rs`
- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/infra/settings.template.toml`
- `crates/workpot-core/tests/config_doc_test.rs`
- `SETTINGS.md`
- `docs/FEATURES.md`

#### Done when

- Tests with a fake notifier cover all three events, the silence about dependency bots, the baseline, a restart, the return from offline, the summary and the off switch.
- A test shows that quotes, backslashes, newlines and markup in a title reach the notifier as plain arguments on both systems.

### S20: Release 0.2.0 with MR tracking

status: done

#### Deliverable

A release pull request for 0.2.0 with MR status, `workpot mrs` and notifications.

#### Files

- `version`
- `CHANGELOG.md`
- `crates/workpot-core/Cargo.toml`
- `crates/workpot-service/Cargo.toml`
- `crates/workpot-cli/Cargo.toml`
- `Cargo.lock`

#### Done when

- `version` is `0.2.0`, all manifests match it, and `CHANGELOG.md` has a `## [0.2.0]` section with the new commands and settings.

#### Out of scope

- Merging without the user's OK. The phase 2 check takes a working week; ask the user whether to continue with S21 meanwhile.

### S21: Group MRs and worktrees by ticket

risk: high

#### Deliverable

A ticket is a key found in the branch name, or else in the MR title. There is no connection to an issue tracker. `workpot tickets` lists the tickets with open MRs or existing worktrees, with counts and the most urgent status. `workpot ticket KEY` shows all MRs and worktrees of a ticket across repos, including MRs in repos that are not cloned and worktrees without an MR. Both have `--json`.

- `tickets.pattern` is a regular expression with the default `[A-Z][A-Z0-9]+-[0-9]+`. Validate it when the config loads. The first match counts, and keys are compared without case. The key is worked out when reading, so a new pattern applies at once.
- `workpot mrs link <mr> <KEY>` and `workpot mrs unlink <mr>` set a manual key for an MR without one. A manual link wins over the branch and the title. `<mr>` is the web URL or `project/path!12` (`project/path#12` for GitHub); an ambiguous reference is an error that lists the candidates.
- Migration `007_ticket_links.sql` stores the manual links by host, project path and number.
- A default branch such as `main` never belongs to a ticket.

#### Files

- `crates/workpot-core/Cargo.toml`
- `crates/workpot-core/src/services/tickets.rs`
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/src/infra/migrations/007_ticket_links.sql`
- `crates/workpot-core/src/infra/migrations.rs`
- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/infra/settings.template.toml`
- `crates/workpot-core/tests/tickets_test.rs`
- `crates/workpot-core/tests/config_doc_test.rs`
- `crates/workpot-service/src/`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/src/ticket_display.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `SETTINGS.md`
- `docs/api.md`
- `docs/json-output.md`
- `docs/FEATURES.md`

#### Done when

- Tests cover: key from the branch, key from the title, branch before title, manual link before both, no key, a custom pattern, an invalid pattern, one ticket across two repos, an MR without a clone and a worktree without an MR.
- An unknown key makes `workpot ticket` exit with 1 and a clear message.

### S22: Add `workpot start`

status: dropped
risk: high

Dropped on 2026-12-25: ticket folders are out of scope for now. The text below is kept for later.

#### Deliverable

`workpot start KEY --repo a --repo b [--branch NAME]` creates one worktree per repo, all on the same branch name, side by side in one ticket folder: `<tickets.root>/<KEY>/<repo name>`.

**Before starting this step, ask the user where ticket folders should live.** `tickets.root` has no default; without it the command fails and says which setting to add.

- The branch name defaults to the key. A `--branch` that does not contain the key according to `tickets.pattern` is refused, because the worktree would not be found under its ticket.
- The key must match the whole pattern and must be a single safe folder name.
- `<repo>` accepts the same identifiers as `workpot open`. A repo that is not cloned is cloned first when its policy allows it.
- Per repo: fetch, then use the existing local branch, or else track the remote branch, or else create the branch from the remote's default branch. The user's current checkout is not touched.
- Two repos with the same name get distinct folder names, with the parent path segment added.
- Check all repos before creating anything: unknown repo, branch already checked out elsewhere, target folder in use. If a later step still fails, keep what was created, report each repo and exit with 1. Running the command again skips finished repos.
- Afterwards refresh the affected locations, so `workpot ticket KEY` shows the new worktrees at once.

#### Files

- `crates/workpot-core/src/services/ticket_worktrees.rs`
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/infra/settings.template.toml`
- `crates/workpot-core/tests/ticket_start_test.rs`
- `crates/workpot-core/tests/config_doc_test.rs`
- `crates/workpot-service/src/`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `SETTINGS.md`
- `docs/api.md`
- `docs/FEATURES.md`

#### Done when

- Tests with real temporary repos cover: two repos, a new branch from the default branch, an existing local branch, an existing remote branch, a bare layout, a second run, a branch that is checked out elsewhere, equal repo names, a missing `tickets.root`, and keys such as `../x`.
- A test shows that the source checkout keeps its branch and its uncommitted changes.

#### Out of scope

- Pushing the branch, opening MRs and starting an editor.

### S23: Add `workpot finish`

risk: high

#### Deliverable

`workpot finish KEY [--dry-run]` removes the worktrees of a ticket whose MRs are merged. The user created these worktrees with git; they belong to the ticket when S21 matches them to its key. The command deletes files, so every check must pass; anything uncertain keeps the worktree and prints the reason. The command refreshes the MR state first; if the host cannot be reached, it removes nothing.

A worktree is removed only when all of these hold:

- it is a linked worktree; a main checkout or a bare repo is never removed
- its matched MR is merged
- it has no uncommitted changes, no untracked files, no conflicts and no merge or rebase in progress
- its `HEAD` is the MR's head commit or an ancestor of it, which shows that everything was pushed even when the remote branch is gone after the merge
- it is not locked and has no submodules

Reuse the checks in `services/remote_prune.rs` and `infra/git.rs` where they fit. Run `git worktree remove` without `--force`. Git deletes ignored files such as a local `.env` together with the worktree; name them in the `--dry-run` output. Keep the local branch. Remove nothing but the worktrees themselves, not the folders around them. Exit with 0 when the run completed, even if worktrees were kept, and list both groups.

#### Files

- `crates/workpot-core/src/services/ticket_worktrees.rs`
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/services/remote_prune.rs`
- `crates/workpot-core/src/infra/git.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/tests/ticket_finish_test.rs`
- `crates/workpot-service/src/`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `docs/api.md`
- `docs/FEATURES.md`

#### Done when

- One test per condition shows that the worktree is kept with the right reason, and one shows a removal when all hold.
- Tests cover: a commit made after the merge, a deleted remote branch, an unreachable host, two repos of which one is not merged, and `--dry-run` changing nothing.

### S24: Release 0.3.0 with tickets

#### Deliverable

A release pull request for 0.3.0 with ticket grouping and `workpot finish`.

#### Files

- `version`
- `CHANGELOG.md`
- `crates/workpot-core/Cargo.toml`
- `crates/workpot-service/Cargo.toml`
- `crates/workpot-cli/Cargo.toml`
- `Cargo.lock`

#### Done when

- `version` is `0.3.0`, all manifests match it, and `CHANGELOG.md` has a `## [0.3.0]` section with the new commands and settings.

#### Out of scope

- Merging without the user's OK, and starting S25. The user first uses phases 1 to 3 for about two weeks and then decides whether to continue.

### S25: Add `workpot mcp` with read tools

#### Deliverable

`workpot mcp` runs an MCP server over stdio with the official Rust SDK (`rmcp`, version 3 on crates.io). It is a thin client of the service and starts it like any other command. Read tools:

- `where_am_i`: the project, branch, ticket, MR and sibling worktrees of a folder; the working directory by default.
- `show_ticket`: the MRs and worktrees of a ticket
- `list_my_mrs`: MRs with their status, optionally only those that need the user
- `find_repo`: fuzzy search over the catalog, cloned or not

The server's `instructions` contain the result of `where_am_i` for the working directory at start, so that a new session knows its ticket, MRs and sibling repos without being asked. They hold only keys, references, paths and statuses, never MR titles. Tool results mark titles as text written by other people. Logs go to stderr, because stdout belongs to the protocol.

Tokio stays inside this command. `docs/mcp.md` shows how to register the server in Claude Code, Codex and Cursor. Check whether each of them starts the server in the session's folder; if one does not, use the MCP roots it sends or document the limit.

#### Files

- `crates/workpot-cli/Cargo.toml`
- `Cargo.lock`
- `crates/workpot-cli/src/mcp.rs`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/tests/mcp_test.rs`
- `crates/workpot-service/src/`
- `docs/mcp.md`
- `README.md`

#### Done when

- Tests drive the real binary over stdio: initialise, list the tools and call each one.
- Tests cover `where_am_i` in a worktree and outside any project, and show that `instructions` contain the ticket key but not the MR title.
- A test checks the full list of tool names, so that adding a write tool needs a deliberate change.
- `distribution_contract.rs` still passes.

#### Out of scope

- Tools that repeat what GitLab's or GitHub's own MCP servers offer.
- Tools that create worktrees, push, finish a ticket, clone, delete clones or convert repos.

### S26: Let MCP start a ticket worktree

status: dropped

Dropped on 2026-12-25 together with S22, whose service method it needs. The text below is kept for later.

#### Deliverable

The MCP tool `start_ticket_worktree` with a ticket key, one repo and an optional branch name. It calls the same service method as `workpot start` and returns the folder. It is the only tool that changes anything apart from the settings tools of S27, and its MCP annotations say that it writes but does not destroy.

It never clones: for a repo that is not cloned it returns an error that names `workpot clone`. Pushing, finishing a ticket, deleting clones and converting repos are not available through MCP.

#### Files

- `crates/workpot-cli/src/mcp.rs`
- `crates/workpot-cli/tests/mcp_test.rs`
- `crates/workpot-service/src/`
- `docs/mcp.md`

#### Done when

- Tests cover: success, a second call for the same repo, a repo that is not cloned, a missing `tickets.root` and an invalid key.
- A test checks the full list of tool names, so that adding another write tool needs a deliberate change.

### S27: Change settings through MCP, with approval for dangerous ones

risk: high

#### Deliverable

Three MCP tools backed by the service: `explain_settings` (documentation, current value and default), `propose_settings` (checks a change and returns the exact difference to `config.toml`, or the validation errors, without writing) and `apply_settings` (writes a proposal by its id). The file stays the source of truth, and its comments survive.

A proposal that touches a guarded setting cannot be applied through MCP. `apply_settings` answers `approval_required`, and the user runs `workpot settings approve <id>`, which shows the difference and asks for confirmation on the terminal. It refuses to run without a terminal and has no flag to skip the question. `workpot settings proposals` lists what is waiting.

Guarded settings:

- command templates: `launch_cmd`, `fetch`, `push_cmd`, `pull_cmd`
- automatic cloning: `clone_policy = "auto"` on a remote
- anything that deletes: `migration.delete_original`

Guard the setting whichever way it is written, also when a whole `[[remotes]]` entry is added. New settings must be classified: a test fails when a key is neither guarded nor listed as safe.

Proposals live in the service's memory. They expire after 24 hours and whenever `config.toml` changes. Document the limit honestly in `docs/mcp.md`: this protects against an agent that uses only MCP. An agent with a shell can edit the file directly.

#### Files

- `crates/workpot-core/src/services/settings.rs`
- `crates/workpot-core/src/services/mod.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/tests/settings_test.rs`
- `crates/workpot-service/src/`
- `crates/workpot-service/tests/settings_test.rs`
- `crates/workpot-cli/src/mcp.rs`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/tests/mcp_test.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `SETTINGS.md`
- `docs/api.md`
- `docs/mcp.md`

#### Done when

- Tests cover: a safe change applied, an invalid change, every guarded setting refused through MCP, a mixed proposal treated as guarded, an expired proposal, a file edited after the proposal, and comments preserved.
- A test shows that `settings approve` fails without a terminal.
- The classification test covers every key of `Config`.

### S28: Move display settings from the service to the CLI

#### Deliverable

`Config` no longer contains the five display settings. The CLI reads its own from `cli.toml` next to `config.toml`; a missing file means defaults.

- `max_recent_days` (14) and `min_recent_count` (3) move to `cli.toml`. The CLI passes them to the ordering code in `repo_priority.rs` as a small struct instead of `Config`.
- `max_pinned` (5) moves too. The CLI checks it before pinning, and the limit leaves `org::set_pin`.
- `max_visible_rows` and `stale_dirty_days` belonged to the tray. Delete them, and `services/stale_dirty.rs` if S13 left it.
- `service.active_days` stays in `config.toml`: it controls watching, not display.
- Old keys that are still in `config.toml` are ignored, with one warning in the log and in `workpot status` that names them and their new place. `settings init` writes both files.

#### Files

- `crates/workpot-core/src/domain/config.rs`
- `crates/workpot-core/src/infra/config_doc.rs`
- `crates/workpot-core/src/infra/settings.template.toml`
- `crates/workpot-core/src/services/repo_priority.rs`
- `crates/workpot-core/src/services/org.rs`
- `crates/workpot-core/src/services/stale_dirty.rs`
- `crates/workpot-core/src/services/settings.rs`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/tests/`
- `crates/workpot-service/src/`
- `crates/workpot-cli/src/display_config.rs`
- `crates/workpot-cli/src/list_display.rs`
- `crates/workpot-cli/src/main.rs`
- `crates/workpot-cli/tests/cli_smoke.rs`
- `SETTINGS.md`

#### Done when

- `Config` has none of the five fields, and no API method returns them.
- Tests cover: defaults without `cli.toml`, changed values, a broken `cli.toml` with a clear error, the pin limit in the CLI, and the warning for old keys.
- The ordering tests pass with the same expected results.

### S29: Release 0.4.0 with MCP

#### Deliverable

A release pull request for 0.4.0 with `workpot mcp`, the settings tools with approval, and the display settings in `cli.toml`.

#### Files

- `version`
- `CHANGELOG.md`
- `crates/workpot-core/Cargo.toml`
- `crates/workpot-service/Cargo.toml`
- `crates/workpot-cli/Cargo.toml`
- `Cargo.lock`

#### Done when

- `version` is `0.4.0`, all manifests match it, and `CHANGELOG.md` has a `## [0.4.0]` section that names the moved settings and links to `docs/mcp.md`.

#### Out of scope

- Merging without the user's OK. Recipes and the VS Code extension need their own plan.
