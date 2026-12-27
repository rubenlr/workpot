# Git commands

Helpers that work in any git repository, without Workpot. `git` runs them when their binary is in your `PATH`.

Install them with their man pages from the [Homebrew tap](../INSTALL.md#git-commands):

```bash
brew install rubenlr/workpot/workpot-git
```

From a clone of this repository, `cargo install --path crates/workpot-git-cli` installs the commands without the man pages.

## `git leftovers`

Lists the local branches, each with one label, and deletes the finished ones when you ask for it.

```bash
git leftovers                 # fetch, then list
git leftovers --delete        # list, then ask for each finished branch
git leftovers --delete -y     # list, then delete every finished branch
git leftovers --no-fetch      # use the remote branches as they were last fetched
git leftovers --json          # for scripts
git leftovers -C ~/code/api   # another repository
```

Without `--delete` it only lists: no local branch and no file of yours changes. The fetch updates and prunes the remote-tracking branches, and can add tags, as `git fetch` does.

### Words

| Word           | Meaning                                                                                                                                                      |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Target         | A remote branch where work lands: the default branch of a remote, `main`, `master` and `release/*` on any remote, and what `workpot-git.target` names        |
| Protected      | A branch with the name of a target, `main`, `master` or `release/*`, or one that `workpot-git.protected` names. It is not listed                            |
| Own upstream   | The upstream of a branch, if it has the same name and is not protected. A branch made with `git switch -c feat origin/main` has none                        |
| Unlanded       | A commit that no target contains. Work that is only in a local `main` has not landed                                                                        |

### Labels

| Label      | Meaning                                                               |
| ---------- | --------------------------------------------------------------------- |
| `merged`   | All commits are in a target, as they are or rebased                   |
| `squashed` | The whole change is in a target                                       |
| `stacked`  | Lower branch of a stack whose upper branch is `squashed`              |
| `gone`     | The own upstream was deleted, but nothing proves that the work landed |
| `new`      | No unlanded commits, and no sign that it ever had work                |
| `local`    | Has unlanded commits and no own upstream                              |
| `tracked`  | Has unlanded commits and an own upstream                              |

A branch without unlanded commits had work of its own if its reflog shows a commit that was made on it, or if its own upstream is gone. A fast-forward is not a commit, and what a copy (`git branch -c`) took over from its source does not count. If `git reset`, `git branch -f`, a forced fetch or push, or `git update-ref` took the branch off commits that no target contains, and no commit was made on it since, it is `new`, and the output shows the last of those commits:

```
new      feature/search  (took off 1a2b3c4d5e6f)
```

### Branches that landed by a squash or a rebase

A branch with unlanded commits is compared with each target. Without proof it stays `gone`, `local` or `tracked`. In this order, for each target:

1. If the branch has no difference to the point where it left the target, such as work and its revert, there is nothing to prove.
2. `merged`, if the branch has no merge commit and each of its commits is in the target with the same patch-id (`git patch-id --verbatim`, so whitespace counts).
3. `squashed`, if one commit of the target has the patch-id of the whole change. Not used with more than one merge base.
4. `squashed`, if a simulated merge of the branch into the target changes nothing.

A match of 2 or 3 counts only if a simulated merge of the branch into the matched commit gives the tree of that commit, so that the same change in another, identical block of a file does not count. After the targets, a branch is `stacked` if it is below a `squashed` branch and every path that it changed has the same content in both.

A branch of one commit that was squashed is mostly `merged`, because the squash has the same patch-id as that commit.

The comparisons and the simulated merges run in an empty temporary repository that reads the objects of yours. Your config and attributes, such as a `merge=ours` driver or `diff.algorithm`, change nothing, and no object is added to your repository. If a check fails, such as for objects that a partial clone does not have, a warning names the branch, and it keeps its label.

### Delete

`--delete` removes local branches with the label `merged`, `squashed` or `stacked`, and no others. `gone`, `new`, `local` and `tracked` stay, also with `-y`. Nothing is deleted on a remote.

For each finished branch it asks `delete <name> (<label>)? [y/N/all/quit]`:

| Answer        | What happens                                 |
| ------------- | -------------------------------------------- |
| `y`, `yes`    | Delete this branch                           |
| `n`, `no`, empty line | Keep it                              |
| `a`, `all`    | Delete this and every finished branch after it |
| `q`, `quit`, end of input | Keep this and all that follow    |

Any other answer asks again. Questions are printed on stderr. They need a terminal for stdin and stderr: without one, and with `--json`, `--delete` without `-y` deletes nothing, lists, and exits with 1.

A finished branch is kept, and the reason is printed, when:

- a worktree has it checked out: switch to another branch there first. Where the file system ignores case (`core.ignorecase`), a worktree on `FEAT` counts for the branch `feat`. Git also refuses a branch that is being rebased or bisected in a worktree. For a worktree that is gone from disk, run `git worktree prune`. In a bare repository, the branch that `HEAD` names stays.
- open work is built on it (see below).
- it is no longer at the commit that was checked.
- git refuses, for example because a `reference-transaction` hook says so.

#### Open work that is built on a finished branch

A `squashed`, `stacked` or rebased branch has commits that no target contains. A branch that was started on them needs it to know where its own work begins. So it stays while open work shares any of those commits and does not have the work as it landed:

- **Open** is every local branch that is not one of the finished branches of this run, including protected ones and those that could not be read or checked, and the detached `HEAD` of a worktree. The finished branches of one stack do not keep each other.
- It **has the work as it landed** when it contains the commit of the target with which the work landed. Merge the target into it, or rebase it onto the target. When only a simulated merge proved the work, there is no such commit: then a merge of the finished branch into what the open one has of the target must change nothing there.

A `merged` branch whose commits are all in a target needs no such check.

#### Restoring a branch

Each deleted branch is printed with its full hash, its upstream, and a command that creates it again, with its settings in the config of the repository:

```
deleted feature/search (was 1a2b3c4d5e6f7a8b9c0d1a2b3c4d5e6f7a8b9c0d, upstream origin/feature/search)
  restore: git --git-dir='/code/api/.git' branch 'feature/search' 1a2b3c4d5e6f7a8b9c0d1a2b3c4d5e6f7a8b9c0d && ...
```

The command is for a POSIX shell, such as `sh`, `bash` or `zsh`. A name with characters that cannot be shown safely is written as `"$(printf '...')"`. A setting whose value is a URL with a password is left out, and the output says so.

Each one is printed as soon as the branch is gone, not at the end of the run. With `--json` it goes to stderr, and the report on stdout holds it too. Ctrl-C (or `SIGTERM`) during a delete waits until the branch is printed; a second one does not wait. Run the command soon: without the branch and its reflog, git removes the commits after a while.

The branch is deleted with your `git branch -D`, so your hooks run. That command cannot be told which commit it has to find: if the branch moves between the last check and the delete, it is created again where it was, and reported as kept.

With `--no-fetch`, or for a remote that could not be fetched, branches are judged by the remote branches as they were last fetched, with a warning. Work that was removed from a remote since then still counts as landed.

### Configuration

Both keys can be repeated, and add to the built-in names. A pattern is matched against the name of the branch without the remote, and `*` also matches `/`.

```bash
git config --add workpot-git.target develop
git config --add workpot-git.protected 'deploy/*'
```

### Fetch

All remotes are fetched with `--prune --no-prune-tags`, so that local tags stay whatever `fetch.pruneTags` says. If a remote cannot be reached, a warning says so and the last known remote branches are used. A remote whose fetch refspec writes outside `refs/remotes/`, as that of a mirror does, is not fetched, because pruning it could delete local branches.

At a terminal, git can ask for a passphrase. Without one, a question fails the fetch, and so does a remote that takes more than two minutes.

### JSON

Stdout holds one object. Every key is always there; a value that does not apply is `null`. `schema` changes when a key goes away or gets another meaning.

| Key         | Holds                                                                                              |
| ----------- | -------------------------------------------------------------------------------------------------- |
| `schema`    | `1`                                                                                                |
| `branches`  | Objects with `name`, `label`, `commit`, `upstream` (the own upstream) and `dropped` (the commit that the branch was taken off) |
| `skipped`   | Branches that could not be read, with `name` and `reason`                                          |
| `unfetched` | Remotes that were not fetched, with `name` and `reason`                                            |
| `unchecked` | Listed branches for which the search for a squash or a rebase failed, with `name` and `reason`     |
| `deleted`   | Objects with `name`, `commit`, `upstream`, `restore` (the command) and `note` (what it does not restore) |
| `kept`      | Finished branches that `--delete` did not delete, other than by your answer, with `name` and `reason` |

Names are as git has them: remove control characters before you print them in a terminal.

### Exit codes

| Code | Meaning                                                                                                   |
| ---- | --------------------------------------------------------------------------------------------------------- |
| 0    | Success. Also when you answered `n` or `quit`                                                              |
| 1    | A branch was skipped or could not be checked, a remote was not fetched, or `--delete` kept a finished branch or had nobody to ask (the list is still printed); or the repository cannot be judged, or another error stops the command (nothing is printed) |
| 2    | Wrong arguments                                                                                           |

A repository cannot be judged when it is a shallow clone, has no remote or no target, or when git is older than 2.39. The message says what fixes it.
