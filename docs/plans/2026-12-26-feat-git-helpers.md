---
title: Reusable git helpers (leftovers, base, catchup)
type: feat
date: 2026-12-26
origin: Maintainer's proto-plan and three independent reviews, 2026-12-26
---

## Goal

Workpot grows from a CLI and a service into a CLI, a service and a set of small helpers. Each helper is a library, a command, or both.

Proposed text for `AGENTS.md`:

> Build tools that are useful to the maintainer first, and package them so that the community can reuse each one without Workpot.

The first helpers are one library and three git commands:

| Name            | Kind    | Does                                                             |
| --------------- | ------- | ---------------------------------------------------------------- |
| `workpot-git`   | library | All the logic below                                              |
| `git leftovers` | command | Lists local branches with a label, and deletes the finished ones |
| `git base`      | command | Finds the bases of a branch or commit                            |
| `git catchup`   | command | Brings branches up to date with their bases                      |

| Req | Requirement | Steps |
| --- | --- | --- |
| R1 | The goal "useful first, reusable by the community" is stated in `AGENTS.md` | S1 |
| R2 | A library without knowledge of Workpot, used by `workpot-core` | S1 |
| R3 | `git leftovers` lists local branches with a label and finds squash merges | S2, S3 |
| R4 | `git leftovers --delete` asks for each branch; `-y` skips the questions | S4 |
| R5 | The lower branches of a stack that was squashed as a whole are found | S3 |
| R6 | The git commands install without Workpot: two formulas, one tap | S5 |
| R7 | `git base` finds the bases of any branch or commit: the branch it was created from, and those merged into it later | S6, S7 |
| R8 | `git catchup` updates the current branch and merges its bases in the right order | S8 |
| R9 | `--rebase`, and a forced push only with `--force-with-lease` | S9 |
| R10 | `--all` for the open local branches, in worktrees, parents before children | S10 |
| R11 | No path loses, publishes or deletes work that has not landed | S2 to S10 |

## How to run this plan

Give an agent this file and ask it to implement the plan. That request authorizes it to push, open pull requests and merge **its own** pull requests of these steps, without asking again. **A merge publishes** (`docs/releasing.md`), so a run of the whole plan makes releases without any stop for approval.

### Orchestration

The main agent does not implement. It runs the steps in order, one subagent per step, and waits for each one before it starts the next.

1. Fetch, and read the `status:` lines on `origin/master`. The next step is the first one that is not `done`. If an argument names a step, start there.
2. Read the progress log. An unfinished entry for the step is resumed at its `stopped-phase`.
3. Start one foreground subagent on the most capable model, at high effort for a step with `risk: high`. Its prompt holds the step's whole section, **Conventions**, **Verify**, **Caps**, the phases below and the phase to resume at. It works in this repo and returns one block: step, phase reached, branch, commits, pull request, merge commit, verdict, and decisions left for the maintainer.
4. Append the block to the progress log. On success, check that `origin/master` shows the step as `done`. Then wait until the release of the merge has finished (release pull request merged, `release.yml` green) before the next step.
5. At the end, report all blocks and all decisions left for the maintainer.

### Phases of one step

Skills come from the `rrraw` plugin. `s-git`, `s-coder` and `s-tester` are loaded with the Skill tool. `s-refactor`, `s-review` and `s-gh` do not allow that: read `skills/<name>/SKILL.md` in the installed plugin and follow it. Use no other coding, testing, review or shipping skills.

| Phase       | Skill        | What happens                                                                                                    | Goes on when |
| ----------- | ------------ | --------------------------------------------------------------------------------------------------------------- | ------------ |
| `branch`    | `s-git`      | Clean tree; new branch `<type>/git-helpers-s<n>-<slug>` from the fetched `origin/master`                        | The branch exists |
| `implement` | `s-coder`    | Build the **Deliverable**. Load the Rust rules. Commit                                                          | **Verify** passes |
| `refactor`  | `s-refactor` | Changed files only (scope `MR`), epoch limit `refactor_cap`. Behaviour does not change. Commit                  | Status `complete`, **Verify** passes |
| `tests`     | `s-tester`   | A test for every case under **Done when**; then look for untested changed code. At most `tests_cap` epochs      | No gap is left, **Verify** passes |
| `review`    | `s-review`   | `--review --all --fix` against `origin/master`. Commit the fixes                                                | Decision `pass` or `warnings`, **Verify** passes |
| `ship`      | `s-git`, `s-gh` | Set the step to `status: validating` and commit; push; open the pull request with the repo's template          | The pull request exists |
| `fix`       | `s-gh`       | Wait for the checks; fix failing checks and review threads (`--fix --pr`). Never weaken a test or skip a hook   | Checks green, no open thread that blocks |
| `merge`     | `s-gh`       | Commit `status: done` as the last commit, push, wait for the checks again, then `--smerge`. No `--admin`        | Merged |

`s-gh` uses commands and templates of `s-ci` in the same plugin; load what it points to. In a subagent nobody can answer a question: where a skill would ask, take its documented safe default, or return a stop.

### Stops

The main agent resumes these by itself, at most three times per step: the network or GitHub is unreachable (poll `git ls-remote origin HEAD` for up to 60 minutes), checks that are still running, and a refactor that only lacks its confirming epoch.

Everything else ends the step: **Verify** still red after its fix attempts, a cap reached with work left, a blocked merge, a failed release, a dirty tree, or a finding about security. The main agent then asks: continue after I intervene, abort, or skip this step. A skipped step leaves the later ones without its code; say so.

## Progress log

`.ai/implement-plan/2026-12-26-feat-git-helpers/ledger.md`

## Caps

refactor_cap: 10
tests_cap: 10

## Conventions

- Read `AGENTS.md` first; it applies to every step. A later step may rely on code that earlier steps have merged.
- Production code follows the `rrraw:s-coder` skill, tests follow `rrraw:s-tester`, local git follows `rrraw:s-git`.
- **Public repo.** No company names, hosts, group paths, real branch names, ticket keys or e-mail addresses in code, tests, docs, commits or pull requests. Use `git.example.com`, `acme/platform` and `ABC-123`.
- **Crates:** all logic is in the library `crates/workpot-git`. The commands in `crates/workpot-git-cli` parse arguments, ask and print. `workpot-core` uses `workpot-git`, never the other way round. The library knows nothing about the catalog, the service, `gh` or `glab`.
- **Git access:** reads use `git2` where it can; everything that writes uses the user's `git`. Branch names never go into a shell string.
- **Own code only.** Other tools gave ideas, but no code is copied, because this repo is under the Unlicense.

Terms, used in all steps and in the code:

- **Target:** a remote branch where work lands. The default branch of each remote (`refs/remotes/<remote>/HEAD`), `main`, `master` and `release/*` on any remote, plus the patterns in the git config key `workpot-git.target`. Only remote-tracking branches count: work that is only in a local `main` has not landed.
- **Protected:** every branch with the name of a target, `main`, `master`, `release/*`, plus the patterns in `workpot-git.protected`. Being protected does not make a branch a target.
- **Own upstream:** the upstream of a branch, if it has the same name and is not protected. `git switch -c feat origin/main` sets `origin/main` as the upstream; that is not an own upstream.
- **Unlanded commits** of a ref: reachable from it, but from no target.
- **Finished:** a branch that the checks of `leftovers` find `merged`, `squashed` or `stacked`. The checks work for any ref, also for remote branches; only the listing is limited to local ones.

**Bases.** A branch can have several, and they form a graph:

- **Source:** the branch that R was created from. It stays a base when it moves on, also when R has no commits of its own yet.
- **Joined:** a branch that was merged into R later. Example: `mine` is created from `master`, then `release/2.0` is merged into it, then `feat/my-new-feature`. All three are bases of `mine`, now and in the future.
- **X is below Y** when X is a base of Y, directly or through others. The default branch is below every other target.
- **Top base:** a base of R that is below no other base of R. Only top bases are merged into R; the lower ones arrive through them.

```
master ──┬──> release/2.0 ─────────┬──> mine        an arrow means "is a base of"
         └──> feat/my-new-feature ─┘                top bases: release/2.0, feat/my-new-feature
```

- **Behind:** a top base that lacks commits of a base below it. R does not get those commits directly, because work that is only in `master` would then land in `release/2.0` with R. The output says "release/2.0 is 6 commits behind master". Whoever maintains that branch updates it.

Rules for all three commands:

- **Safe first.** What can lose work has to be asked for by name: `--delete` asks for each branch unless `-y` is given, and `catchup` forces a push only with `--force-with-lease`. When in doubt, keep the branch or skip it, and say why.
- **Protected branches** are never deleted, merged into, rebased or pushed.
- **Arguments follow git:** `-C <repo>`, and a ref as a positional argument. The repo is resolved once at the start, and `GIT_DIR` and `GIT_WORK_TREE` are respected, so that `git --git-dir=X leftovers` works.
- **User config must not change results.**
  - Diffs for comparison use the same plumbing command on both sides (`git diff-tree`), with external diffs, text conversion and renames turned off, and with full binary content. `git log -p` follows `diff.algorithm`, so mixing the two misses real matches.
  - Simulated merges that prove something run in an empty temporary bare repo, which reads the objects of the real one through `GIT_ALTERNATE_OBJECT_DIRECTORIES`, without the config and attributes of the user or the system. Otherwise a merge driver such as `merge=ours` makes unlanded work look landed.
- **`--json`** on every command.
- **Help:** `-h` works, and each command ships a man page, because `git <command> --help` opens one.
- **Network:** `leftovers` and `catchup` fetch all remotes with `--prune --no-prune-tags` first; `--no-fetch` skips it. Without `--no-prune-tags`, the setting `fetch.pruneTags` makes git delete local tags that were never pushed. If a remote cannot be reached, warn and use the last known refs. `base` never uses the network.
- **Exit codes:** 0 for success, 1 when something was skipped or failed, 2 for wrong usage (from `clap`), 3 for an ambiguous base, 4 when there is no base. A top base that is behind is a note and changes no exit code.
- **Protected branches from a host:** git has no setting for them. A caller such as Workpot can pass in the list. The config keys `workpot-git.target` and `workpot-git.protected` can be repeated and add to the built-in lists.
- **Repo that cannot be judged:** stop, with the command that fixes it, for a shallow clone, for no remote or no target, and for a git that is older than the used options need. Each step finds the version that its options need and records it in one constant.

Tests and pull requests:

- Integration tests in `crates/<crate>/tests/*_test.rs` with real temporary repos and invented names. No network; a remote is a bare repo on disk. The tests do not read the config of the user or the system. Wait on conditions with a deadline, not on fixed sleeps.
- Every case under **Done when** has a test. A branch that must be kept is tested for being kept.
- Conventional Commits. Fill in `.github/pull_request_template.md`; the pull request is squashed, so its title and description become the commit on `master`. Never edit the version or `CHANGELOG.md`.
- CI does not test pull requests on macOS, so run **Verify** on a Mac.
- A change of behaviour updates the matching page in the same pull request. The git commands are described in `docs/git-commands.md`.

## Verify

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace --all-targets`

## Prior art

Ideas only, no copied code. MIT allows copying if its notice is kept, but this repo is under the Unlicense and should not mix licences.

| Tool                                                    | Idea to take                                                    | Why not use it                                               |
| ------------------------------------------------------- | --------------------------------------------------------------- | ------------------------------------------------------------ |
| [git-pare](https://github.com/aeskildsen/git-pare)      | List by default, `--delete`, lower branches of a squashed stack | Very young, no library                                       |
| [worktrunk](https://github.com/max-sixty/worktrunk)     | Order of the checks, care with new branches                     | Full worktree manager, compares with the default branch only |
| [wt-sync](https://github.com/pablospe/worktrunk-sync)   | Conflict prediction, fork commits, push safety                  | Only branches with a worktree, no merge, skips merge commits |
| [git-machete](https://github.com/VirtusLab/git-machete) | Reflog as a hint for the parent                                 | Keeps its own layout file                                    |
| git `%(is-base:)`                                       | Distance along first parents                                    | Picked a leftover sibling for 3 of 4 real branches           |

**Trial on five real repos**, with throwaway scripts:

- Check 4 with exact patch-ids and the confirmation found 14 of 17 branches with commits and a deleted upstream. The other 3 are why `gone` is never deleted.
- The rules of `git base` found a stack of three and gave no sibling as a parent. In both repos where parent and child had both moved on, the reflog told them apart.

## Decisions

- **Homebrew only at first.** `publish = false` stays. Look at crates.io again after S10, when the API of the library has settled.
- **Two formulas, one tap:** `workpot` and `workpot-git`.
- **Several bases** (2026-12-27): the source stays a base when it is ahead, and every branch that was merged in becomes one. Counting commits cannot find them: in the example above `git rev-list --count` gives 9 for `master` and 12 for `release/2.0`.
- **Only top bases are merged** (2026-12-27). A base below them that has more is reported, not merged.
- **Own code**, with ideas from the tools above.

## Deferred to implementation

- What Workpot itself shows with the library, for example finished branches. Scope is decided after S10, in a plan of its own.
- `--remote`, for remote branches without a local one.
- A clean merge after a squashed parent. With the old tip of the parent as the merge base (`git merge-tree --merge-base`), git no longer sees the parent's changes as a conflict. This matters because merge is the default, so most branches in a stack have merge commits and cannot use `--rebase`.

### S1: Move the command runner into the new library workpot-git

status: done

#### Deliverable

The crate `workpot-git` exists and holds the runner for commands, moved from `infra/unattended.rs` in `workpot-core`, with the git helpers it needs (`prepare_git_command`, `scrub_git_env`). `workpot-core` depends on it and still re-exports `printable` and `printable_line`. No behaviour changes.

`AGENTS.md` states the goal with this text, and lists the new crate:

> Build tools that are useful to the maintainer first, and package them so that the community can reuse each one without Workpot.

#### Files

- `Cargo.toml`
- `Cargo.lock`
- `AGENTS.md`
- `crates/workpot-git/Cargo.toml`
- `crates/workpot-git/src/lib.rs`
- `crates/workpot-git/src/unattended.rs`
- `crates/workpot-core/Cargo.toml`
- `crates/workpot-core/src/lib.rs`
- `crates/workpot-core/src/infra/` (`mod.rs`, `git.rs`, and the imports of the files that use the runner)
- `crates/workpot-core/src/services/branch_checkout.rs`
- `crates/workpot-core/src/services/remote_clone.rs`
- `crates/workpot-cli/tests/distribution_contract.rs`

#### Done when

- `workpot-git` depends on no other crate of the workspace, inherits the workspace version and lints, and is not published.
- The unit tests of the runner run in `workpot-git`; all other existing tests pass without a change, except for the list of crates in `distribution_contract.rs` (`workspace_is_the_three_crates_of_the_binary`, `crates_do_not_repeat_the_workspace_version`).

#### Out of scope

- New behaviour, new commands, and moving other parts of `infra/git.rs`.

### S2: List local branches with git leftovers

status: done
risk: high

#### Deliverable

The binary `git-leftovers` in the new crate `workpot-git-cli`, so that `git leftovers` lists local branches, each with one label. This step decides by reachability only; branches that landed by squash or rebase still show as `gone`, `local` or `tracked` until S3.

| Label      | Meaning                                                             | `--delete` |
| ---------- | ------------------------------------------------------------------- | ---------- |
| `merged`   | All commits are in a target, as they are or rebased                 | yes        |
| `squashed` | The whole change is in a target                                     | yes        |
| `stacked`  | Lower branch of a stack whose upper branch is `squashed`            | yes        |
| `gone`     | The own upstream was deleted, but nothing proves that the work landed | no       |
| `new`      | No unlanded commits, and no sign that it ever had work              | no         |
| `local`    | Has unlanded commits and no own upstream                            | no         |
| `tracked`  | Has unlanded commits and an own upstream                            | no         |

A protected branch is not listed. A branch with unlanded commits is `gone` if its own upstream was deleted, `tracked` if it has one, and `local` otherwise. A branch without unlanded commits gets its label like this:

- `new` if a `git reset` or `git branch -f` took the branch off commits that no target contains, and no commit was made on it since; the output has the hash of the last one. Otherwise `merged` if the own upstream is gone, or if the reflog shows a commit that was made on the branch. A fast-forward is not one. Otherwise `new`.

The library gets what all commands need:

- Targets, protected branches, own upstream and unlanded commits, as defined under Conventions. This needs new code: `detect_default_branch` in `crates/workpot-core/src/infra/git.rs` returns the branch that is checked out.
- An interactive mode of the runner. The unattended mode starts a new session and removes `GPG_TTY`, so that passphrase prompts and Ctrl-C do not work.
- The repo is resolved once from the environment and `-C`. Commands that the runner starts later do not inherit `GIT_DIR`.
- The fetch, with `--no-fetch`.

`AGENTS.md` no longer says "one binary" and "a second binary".

#### Files

- `Cargo.toml`
- `Cargo.lock`
- `AGENTS.md`
- `README.md`
- `docs/git-commands.md`
- `crates/workpot-git/src/` (new modules for the repo, branches, reflog and fetch; `unattended.rs`)
- `crates/workpot-git/tests/leftovers_test.rs`
- `crates/workpot-git-cli/Cargo.toml`
- `crates/workpot-git-cli/src/bin/git-leftovers.rs`
- `crates/workpot-git-cli/tests/leftovers_test.rs`
- `crates/workpot-cli/tests/distribution_contract.rs`

#### Done when

- Tests cover the labels `merged`, `gone`, `new`, `local` and `tracked`, `--json`, `--no-fetch`, `-C`, `git --git-dir=X leftovers`, a remote that cannot be reached, a shallow clone and a repo without a remote.
- Tests cover these cases:
- `fetch.pruneTags=true`: a local tag stays
- Branch amended or rebased, then landed with a merge commit: `merged`
- Branch without commits that was only fast-forwarded: `new`
- Own upstream gone, but the work never landed: kept
- New branch without commits; branch that was reset to `main`: kept
- Work only in a local `main`: kept
- A branch whose upstream is `origin/main` has no own upstream.

#### Out of scope

- Squash detection and any deletion.

### S3: Find branches that landed by squash or rebase

status: done
risk: high

#### Deliverable

`git leftovers` labels branches with unlanded commits as `merged` (rebased), `squashed` or `stacked` when it can prove that the work landed. A wrong label deletes work in S4, so without proof the label from S2 stays.

The library offers this check for any ref, also a remote branch, and returns the landing commit if it knows it.

For each target, the first check that matches wins. The numbers start at 2, because check 1 is reachability:

2. **Nothing left to compare.** Unlanded commits, but no difference between the merge base and the tip, for example work and its revert. No proof is possible, so skip the checks below.
3. **Rebased.** The branch has no merge commits, and each of its commits has the same exact patch-id as a commit in `<merge base>..<target>`: `merged`. `git cherry` can be used to find candidates, but not as proof: it ignores whitespace and skips merge commits.
4. **Squashed.** The diff from the merge base to the tip has the same exact patch-id as one commit in `<merge base>..<target>`: `squashed`. Not used if there is more than one merge base.
5. **Content is there.** A simulated merge into the target (`git merge-tree --write-tree`) succeeds and gives exactly the tree of the target: `squashed`.
6. **Stacked.** The tip is an ancestor of a `squashed` branch, and every path that this branch changed has the same content at both tips: `stacked`.

**Confirming checks 3 and 4.** A patch-id has no line numbers, so the same change in another, identical block of a file matches too. A match counts only if a simulated merge of the branch into the matched commit (for check 3 the last one) gives exactly the tree of that commit.

Exact patch-id means `git patch-id --verbatim`. `--stable` ignores whitespace, so the same line inside and outside a Python `if` would count as the same change.

The comparison and the simulated merges follow "User config must not change results" under Conventions. `git merge-tree` prints a tree also when there is a conflict, so check the exit code.

#### Files

- `crates/workpot-git/src/landed.rs`
- `crates/workpot-git/src/lib.rs`
- `crates/workpot-git/tests/landed_test.rs`
- `crates/workpot-git-cli/tests/leftovers_test.rs`
- `docs/git-commands.md`

#### Done when

- Tests cover these cases ("kept" means that the label is not `merged`, `squashed` or `stacked`):
- Squash merge while the target later changed the same lines (check 4 finds it, check 5 does not)
- Squash merge of a branch that had merged the target into itself
- Same change with different indentation in the target: kept
- All commits cherry-picked, but a merge commit of the branch holds a change of its own: kept
- Work and its revert, never landed: kept
- Same change made and reverted in the target before the branch started: kept
- Same change in another, identical block of the file: kept
- `merge=ours` driver, from `.gitattributes` and from `.git/info/attributes`: kept
- `diff.algorithm=histogram` in the user config: same labels as without
- Stack squashed as a whole: lower branches are `stacked`; one whose work the upper branch reverted is kept

#### Out of scope

- Deletion.

### S4: Delete finished branches with git leftovers --delete

status: done
risk: high

#### Deliverable

```
git leftovers                 list only
git leftovers --delete        list, then ask for each finished branch: y / n / all / quit
git leftovers --delete -y     list, then delete every finished branch
```

Only `merged`, `squashed` and `stacked` can be deleted. `gone`, `new`, `local` and `tracked` never are, also with `-y`. There is no `--dry-run` or `-i`. Without a terminal and without `-y`, `--delete` only lists and exits with 1.

- A branch that is checked out in any worktree is kept, with a hint to switch first.
- A `squashed`, `stacked` or rebased branch is kept while an open local branch is still built on its commits and does not contain the work as it landed. Without it, that branch would lose its fork commit. The output names the open branch.
- Check that the branch still points at the commit that was checked, then use `git branch -D`. It refuses for branches in use, also during a rebase in another worktree. `git update-ref -d` does not.
- Print the hash and the upstream of each deleted branch, with the command that restores it.
- Remote branches are never deleted.

#### Files

- `crates/workpot-git/src/` (deletion, and the check for open branches that are built on a finished one)
- `crates/workpot-git/tests/delete_test.rs`
- `crates/workpot-git-cli/src/bin/git-leftovers.rs`
- `crates/workpot-git-cli/tests/leftovers_test.rs`
- `docs/git-commands.md`

#### Done when

- Tests cover each answer (y, n, all, quit), `-y`, no terminal, a branch that is checked out here and in another worktree, and that the printed command restores the branch.
- Tests cover these cases:
- Finished parent with an open child: kept until the child has caught up
- Branch in a rebase in another worktree; branch that moves between the check and the delete

#### Out of scope

- Deleting remote branches.

### S5: Release the git commands as their own archive and Homebrew formula

status: done
risk: high

#### Deliverable

Each release has a second archive per platform with the git commands, and the existing tap has a second formula. `brew install rubenlr/workpot/workpot-git` installs `git-leftovers` with its man page, and does not need Workpot. The formula `workpot` does not change for its users.

- The release scripts, the workflow and the contract tests assume one archive named `workpot-<version>-<target>`. The new one must not be taken for it by a file pattern, nor missed by one. The tap job downloads by the pattern `workpot-${VERSION}-*`.
- `update-homebrew-tap.sh` stops early if the version of the formula `workpot` is current. It has to look at both formulas.
- The archive takes its binaries and man pages from one list, so that later steps only add a name.
- `git <command> --help` opens a man page, so each command has one.

#### Files

- `scripts/package-release.sh`
- `scripts/check-release-artifacts.sh`
- `scripts/check-release-binary.sh`
- `scripts/update-homebrew-tap.sh`
- `.github/workflows/release.yml`
- `docs/homebrew-tap-files/`
- `docs/releasing.md`
- `docs/distribution-strategy.md`
- `INSTALL.md`
- `crates/workpot-git-cli/man/git-leftovers.1`
- `crates/workpot-cli/tests/distribution_contract.rs`
- `crates/workpot-cli/tests/release_scripts_test.rs`

#### Done when

- `release_scripts_test.rs` packs and checks both archives, and updates both formulas in a temporary tap, also when only one of them is out of date.
- The contract tests name both archives for both platforms, and the binary checks (glibc, platform) run for the new binaries as well.
- `INSTALL.md` shows both installs.
- Before the merge, `release.yml` passes when started by hand on the branch with `dry_run` and the tag `v0.0.0-smoke`.

#### Out of scope

- crates.io, and any other package manager.

### S6: Find the bases of a ref in the library

status: validating
risk: high

#### Deliverable

The library finds the bases of a branch or commit R, as defined under Conventions. The answer is the list of bases in the order in which `catchup` merges them. Each one has its branch, the fork commit, the reason, whether it is a top base, and the bases below it that it is behind, with the number of commits. The answer also says when it is ambiguous. No command uses it yet.

1. **Protected branch:** it has no base. Print nothing, exit with 4.
2. **Explicit bases:** `branch.<name>.base` in the git config, or those that the caller passes in, such as the target of a merge request. The config wins. The key can be repeated, and the values are the whole list: nothing is added to it, so a merge that was meant only once can be left out. It sets only the names; the fork commits still come from the steps below. If an explicit base is finished, the rule for a finished base applies. If it no longer exists, say so; `catchup` skips the branch.
3. **Source:** the branch that R was created from, according to the reflog. It is a base also when it contains R or has moved on.
4. **Joined:** for each merge commit on the first-parent chain of R that is not in the source, the branch that was merged. That is the branch with the merged commit on its own first-parent chain; the message of the merge and the reflog of R settle it when there are several. A merge of the own upstream, or of another copy of R, is not a base. Neither is a branch that was created from R, such as a part of the work that was merged back: R is its base. If the merged branch no longer exists and its work has not landed, say so; there is nothing to catch up with.
5. **Source without a reflog**, as in a clone, for a commit or for an old branch:
   1. **Parent:** among the other local and remote branches that are not protected, a possible parent has unlanded commits that are also on the first-parent chain of R. A leftover sibling that only started at the same commit shares none. A local branch and its own upstream count once.
   2. **Direction**, for each possible parent C; the first rule that matches wins: C was created from R: not a parent, which also covers a backup made with `git branch backup`. C contains R: not a parent. R contains C: parent. C is finished and R is not: parent. Otherwise the relation is unknown.
   3. **Nearest parent:** the one that leaves the fewest unlanded commits in R that it does not have. The answer is ambiguous only if a branch with an unknown relation is nearer than that, or if there is no parent but such a branch: list the candidates, exit with 3, and show the command that sets the base.
   4. **No parent:** the target T that R left last: the one with the fewest commits on the first-parent chain of R that T does not have. On a tie, the default branch, and give the tie as the reason.
6. **One target on several remotes** counts once: the one that contains the others. If they have diverged: `upstream`, then the remote of the own upstream, then `origin`. In a fork this keeps `upstream/main` as the base after the first push to `origin`.
7. **Order:** bases below others first. Bases that are not above or below each other: targets first, then the source, then the joined ones in the order of their merges. Branches that are each other's base have no order: say so, and `catchup` skips them.

**Rewritten parent:** a base that was rebased or amended may share nothing any more. Its earlier tips count too, but only those that an amend or a rebase has replaced, according to its reflog. A tip that was left by `git reset` or `git branch -f` does not count: that is how people move commits to another branch, and treating them as commits of the parent would drop them.

**Finished base:** it is replaced by its own bases, and the fork commit stays the last commit that R shares with it. `catchup` needs both, or it replays the commits of the parent again.

**Created from** comes from the reflog: `branch: Created from <name>`, or, if that says `HEAD`, the matching `checkout: moving from <name> to <branch>` in the reflog of `HEAD`. Clones and old branches do not have it.

#### Files

- `crates/workpot-git/src/base.rs`
- `crates/workpot-git/src/base/`
- `crates/workpot-git/src/reflog.rs`
- `crates/workpot-git/src/lib.rs`
- `crates/workpot-git/tests/base_test.rs`

#### Done when

- Tests check the bases, their order, the fork commits, the top bases and the reasons for these cases:
- Created from `master`, then `release/2.0` and a feature branch merged in: three bases, two of them top bases; also after all three have moved on, and without the reflog
- `release/2.0` that has all of `master`, and one that is behind it: reported with the number of commits
- New branch without own commits whose parent moved on: the parent is the base
- Parent and child that both moved on: right with the reflog, ambiguous without it
- Leftover sibling with the same fork commit as the target: no base
- Child that merged `main` after its parent did: the parent is the only top base
- `release/*` cut before and after the branch; branch from a release without own commits
- Finished source, finished joined branch; rewritten parent; stack of three
- Commits moved from a local `main` to a new branch; parent that was reset: neither is a rewritten parent
- Sibling merged into the branch: a joined base, and it does not replace the source
- Joined branch that was deleted, with and without its work landed
- Two branches that were merged into each other: no order
- Branch that was created from R and merged back while both are open: not a base of R, and R stays its base
- Two children of one open parent; backup copy of the branch: neither makes the base ambiguous
- Merge of the own upstream, as `git pull` makes it: not a base
- Fork: `upstream/main` stays the base after the push to `origin`
- Explicit base that is finished, and one that is gone; several explicit bases
- New branch behind `main`; commit on `main`; `main` itself
- Upstream set to `origin/main`; same branch on `origin` and `upstream`

#### Out of scope

- The command, and any change to a repo.

### S7: Show the bases with the command git base

status: active

#### Deliverable

```
git base                      bases of the current branch
git base <branch|commit>      bases of any ref
git base -C <repo> <ref>      in another repo
```

The plain output is only the names of the top bases, one per line, in the order in which `catchup` merges them; most branches have one. `-v` and `--json` show all bases, the graph between them, the fork commits, the reasons, the candidates, and the bases that are behind. An ambiguous base exits with 3, lists the candidates and shows the command that sets one (`git config branch.<name>.base <base>`, with `--add` for a second one). A protected branch has no base: print nothing and exit with 4. The command never uses the network.

The command is part of the archive and the formula `workpot-git`, with a man page.

#### Files

- `crates/workpot-git-cli/src/bin/git-base.rs`
- `crates/workpot-git-cli/tests/base_test.rs`
- `crates/workpot-git-cli/man/git-base.1`
- `docs/git-commands.md`
- `scripts/package-release.sh`
- `docs/homebrew-tap-files/`
- `crates/workpot-cli/tests/release_scripts_test.rs`

#### Done when

- Tests cover the three forms above, a detached HEAD, `-v`, `--json`, a branch with several bases, the exit codes 0, 2, 3 and 4, and that the printed `git config` command settles an ambiguous base.
- The release script test finds `git-base` and its man page in the archive.

#### Out of scope

- Reading merge requests from a host.

### S8: Update the current branch with git catchup

status: active
risk: high

#### Deliverable

```
git catchup                   update, then merge the bases into the current branch
git catchup --push            also push
    --dry-run                 show the plan and stop
```

It acts at once: there is no question and no `-y`. A conflict is undone, and nothing is pushed without `--push`.

**Before anything changes:** fetch, run the checks below, and record the start commit, the bases and the fork commits. Record the remote branches before the fetch: one that the fetch prunes can still be a parent in this run.

**Then:**

1. **Update** from its own upstream, if it has one that still exists. This does what `git pull` does, but not with `git pull`: with `--rebase` that can silently drop commits after somebody forced the remote back.
   - Somebody has taken commits off the remote branch that the local one still has: skip the branch, in this step, the next ones and the push, and say so. Otherwise a merge or push would bring back what was removed on purpose. The reflog of the remote-tracking branch shows it: an earlier tip is not in the current one, and the change was not `update by push`. If every local commit was in an earlier remote tip, as after a rebase on another computer, print `git reset --hard <upstream>` as the way out.
   - The remote has nothing that the branch never had (compared with its reflog): nothing to do.
   - The branch is only behind: fast-forward.
   - Both have moved on: merge. If the branch was rewritten locally after its last push, skip it and say so.
2. **Merge** the top bases, one after the other, in the order of S6. One that the branch contains already, or that a later top base contains, needs no merge. A target is taken from the remote, so an outdated local `main` does no harm. A parent in a stack is the local branch if there is one. If a base is ambiguous or missing, or the bases have no order, the branch is skipped and reported. A top base that is behind a base below it is merged as it is, with a note that says by how much.
3. **Push**, if asked.

**Merge:** pass `--ff`, `--no-squash`, `--commit`, `--no-edit` and `--no-autostash`, so that user config does not change the action. Predict conflicts with `git merge-tree` and skip the branch without touching it. With several top bases, each prediction starts from the result of the merge before it. After a failed merge or Ctrl-C the branch goes back to its recorded start commit, including the update and the merges before it. If the parent was squashed and the merge conflicts, say that it has to be merged by hand.

**Push**

- Only to the own upstream, always plain, with both names (`refs/heads/<branch>:refs/heads/<branch>`) and `--no-follow-tags`. A plain `git push` can push a branch to `main`, depending on `push.default`.
- A branch without an own upstream is not pushed, and the output says so. Never create or recreate an upstream: `--no-fetch --push` is refused, and nothing is pushed to a remote whose fetch failed in this run.
- Skip a branch whose remote has commits that the local one never had.
- If a push fails, the local result stays, and the output says so.

**Checks**

| Situation                                                       | What happens                                                          |
| --------------------------------------------------------------- | --------------------------------------------------------------------- |
| Changed or staged files                                         | Skip the branch and say so. No automatic stash                        |
| Untracked files only                                            | Go on; git itself refuses if it would overwrite one                   |
| An ignored file at a path that the base or upstream brings in   | Skip the branch and say so: git would overwrite it without a word     |
| Changes hidden with `--assume-unchanged` or `--skip-worktree`   | Skip the branch and say so. In a sparse checkout, only for files that exist on disk |
| Merge, rebase, cherry-pick or bisect in progress                | Skip the branch and say so                                            |
| Detached HEAD, or a branch without commits                      | Stop without `--all`; with `--all`, go on with the other branches     |
| Shallow clone                                                   | Stop: the base and the finished branches cannot be known              |
| No remote, or no target found                                   | Stop and name the command that fixes it                               |
| No common history with the base                                 | Skip the branch and say so                                            |
| Git older than the version that the used options need           | Stop and name the needed version.                                       |
| No `user.name` or `user.email`                                  | Stop                                                                  |
| Repo with submodules, and the branch needs a temporary worktree | Skip the branch and say so                                            |
| A hook fails, for example because dependencies are missing      | Undo the merge or rebase, or report the failed push; never skip hooks |

The command is part of the archive and the formula `workpot-git`, with a man page.

#### Files

- `crates/workpot-git/src/catchup.rs`
- `crates/workpot-git/src/lib.rs`
- `crates/workpot-git/tests/catchup_test.rs`
- `crates/workpot-git-cli/src/bin/git-catchup.rs`
- `crates/workpot-git-cli/tests/catchup_test.rs`
- `crates/workpot-git-cli/man/git-catchup.1`
- `docs/git-commands.md`
- `scripts/package-release.sh`
- `docs/homebrew-tap-files/`
- `crates/workpot-cli/tests/release_scripts_test.rs`

#### Done when

- Tests cover a branch behind its base, behind its upstream, and both; `--dry-run` changes nothing; and each row of the checks table that can happen to the current branch.
- Tests cover these cases:
- Somebody forced the remote back, or replaced its commits: branch is skipped, nothing is pushed, local commits stay
- Ignored `.env` that the base now tracks: the file of the user stays
- `branch.<name>.mergeOptions=--squash` and `push.followTags=true`
- `--no-fetch --push`: refused; fetch fails, then `--push`: nothing is pushed
- Upstream set to `origin/main` with `push.default=upstream`: nothing goes to `main`
- Conflict after the update step, and in the second of two merges: branch is back at its start commit
- `release/2.0` and a feature branch as top bases: merged in that order; one that contains the other gives one merge
- `release/2.0` that is behind `master`: nothing of `master` is merged directly, the note says by how much, exit code 0
- A remote branch into which somebody merged `main` is updated right.
- Ctrl-C during a merge leaves the branch at its start commit.
- The release script test finds `git-catchup` and its man page in the archive.

#### Out of scope

- `--rebase`, `--all` and temporary worktrees.

### S9: Rebase with git catchup --rebase

status: active
risk: high

#### Deliverable

```
git catchup --rebase                             update, then rebase the current branch onto its base
git catchup --rebase --push --force-with-lease   also push
```

The update from the own upstream and the move onto the base both rebase instead of merging. Onto the base it is always `git rebase --onto <base> <recorded fork commit>`, which also handles a parent that was squashed. If the update moves the branch, the fork commit is worked out again against the recorded base.

- `--rebase` skips branches with unlanded merge commits, on the branch or on its own upstream, before the update, because a rebase would flatten them. A branch with several top bases always has some, unless they are explicit; it is skipped then too.
- If a branch was rewritten locally after its last push and the remote has new commits as well, skip it and say so.
- Pass `--merge`, `--empty=drop`, `--reapply-cherry-picks`, `--no-update-refs`, `--no-fork-point`, `--no-autosquash`, `--no-autostash` and `--no-rebase-merges`. `rebase.updateRefs` would move other branches. Without `--reapply-cherry-picks`, git drops a commit that differs from one in the base only in whitespace.
- Do not predict conflicts: `git merge-tree` reports some that `--onto` does not have. Try it, and on a conflict abort and go back to the recorded start commit.
- When a merge conflicts after the parent was squashed, `git catchup` now suggests `--rebase` if the branch has no merge commits.

**With `--rebase`, nothing may get lost, in the update and in the move onto the base.** Each unlanded commit of the branch that is not in the result must be one of these; otherwise undo, skip the branch and list the commits:

- it is in the new base;
- it became empty, because the new base has exactly the same change;
- it belongs to a parent that is finished, or that an amend or rebase has rewritten.

The output always lists the commits that were left out.

**Push**

- `--push` alone is always a plain push.
- `--force-with-lease` is used only if the user gives it, and only for branches that a rebase has rewritten, in this run or an earlier one according to the reflog. It needs `--push`. The lease names the exact commit that was checked: `--force-with-lease=<branch>:<sha>`.
- `--rebase --push` without `--force-with-lease`: if a branch that is already pushed would be rewritten, stop before changing anything and name the missing flag.

#### Files

- `crates/workpot-git/src/catchup.rs`
- `crates/workpot-git/tests/catchup_rebase_test.rs`
- `crates/workpot-git-cli/src/bin/git-catchup.rs`
- `crates/workpot-git-cli/tests/catchup_test.rs`
- `crates/workpot-git-cli/man/git-catchup.1`
- `docs/git-commands.md`

#### Done when

- Tests cover these cases:
- Commits moved from a local `main` to a new branch, then `--rebase`: all are still there
- Parent that exists only on the remote and is pruned by the fetch of this run
- Own commit that differs from one on the remote only in indentation, with `--rebase`: conflict, not dropped
- Somebody merged `main` into the remote branch: skipped with `--rebase`, right with a merge
- Second run after a rebase that was not pushed: no duplicated commits
- `rebase.updateRefs=true`: no other branch moves
- `--rebase --push` without `--force-with-lease`: nothing changes
- After a squashed parent, only the own commits of the branch are replayed, and the output lists the ones that were left out.
- `--force-with-lease` without `--push` is a usage error.

#### Out of scope

- `--all`, and rebasing branches that contain merge commits.

### S10: Catch up all open branches with git catchup --all

status: active
risk: high

#### Deliverable

`git catchup --all` works on all open local branches, with every option of the current branch (`--rebase`, `--push`, `--force-with-lease`, `--dry-run`).

- **Order:** the graph of all branches: each one after all its bases, also the joined ones. The start commit, bases and fork commits of every branch are recorded before the first change, because moving a parent changes what git can find out about its children. This run may rebase a parent; its child then uses `--onto` with its recorded fork commit.
- **Left out:** finished and protected branches, those without unlanded commits, and those whose unlanded commits are all by other authors (compared with `user.email`). The last ones are listed: a branch that was checked out for a review belongs to somebody else.
- **Skipped and reported:** an ambiguous base, and branches that are each other's base, because they were merged into each other or because of explicit settings.
- **Conflict or skip:** report it, skip the branches built on it, go on with the rest, and exit with 1.

There is no `--worktree` flag, because this is the only mode for other branches:

| Branch                      | What happens                                  |
| --------------------------- | --------------------------------------------- |
| Current one, clean          | Worked on in place                            |
| Current one, with changes   | Skipped and reported                          |
| Has a clean worktree        | Worked on there; the worktree stays           |
| Has a worktree with changes | Skipped and reported                          |
| Has no worktree             | Temporary worktree, always removed at the end |

A branch that needs a temporary worktree is skipped if the repo has submodules. Ctrl-C undoes the branch in progress and removes the temporary worktree. The next run removes one that a crash has left behind; it recognises them by their location.

#### Files

- `crates/workpot-git/src/catchup.rs`
- `crates/workpot-git/src/worktree.rs`
- `crates/workpot-git/tests/catchup_all_test.rs`
- `crates/workpot-git-cli/src/bin/git-catchup.rs`
- `crates/workpot-git-cli/tests/catchup_test.rs`
- `crates/workpot-git-cli/man/git-catchup.1`
- `docs/git-commands.md`

#### Done when

- Tests cover each row of the worktree table, a stack of three, a branch with a joined base that is caught up in the same run, two branches that were merged into each other, a detached HEAD with `--all`, a repo with submodules, and a temporary worktree left by a crash.
- Tests cover these cases:
- `--all --push` with a local copy of somebody else's branch: left out
- Squashed parent, and a parent rebased in the same run: only own commits are replayed
- Conflict in the middle of a stack; worktree with changes; Ctrl-C with a temporary worktree

#### Out of scope

- Remote branches without a local one (`--remote`).
