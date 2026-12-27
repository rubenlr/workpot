# Git commands

Helpers that work in any git repository, without Workpot. `git` runs them when their binary is in your `PATH`.

They are not part of a release yet. From a clone of this repository, `cargo install --path crates/workpot-git-cli` installs them.

## `git leftovers`

Lists the local branches, each with one label.

```bash
git leftovers                 # fetch, then list
git leftovers --no-fetch      # use the remote branches as they were last fetched
git leftovers --json          # for scripts
git leftovers -C ~/code/api   # another repository
```

It only lists. Nothing of yours changes except the remote-tracking branches, which the fetch updates and prunes.

### Words

| Word           | Meaning                                                                                                                                                      |
| -------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Target         | A remote branch where work lands: the default branch of a remote, `main`, `master` and `release/*` on any remote, and what `workpot-git.target` names        |
| Protected      | A branch with the name of a target, `main`, `master` or `release/*`, or one that `workpot-git.protected` names. It is not listed                            |
| Own upstream   | The upstream of a branch, if it has the same name and is not protected. A branch made with `git switch -c feat origin/main` has none                        |
| Unlanded       | A commit that no target contains. Work that is only in a local `main` has not landed                                                                        |

### Labels

| Label     | Meaning                                                               |
| --------- | --------------------------------------------------------------------- |
| `merged`  | All commits are in a target, and the branch had work of its own       |
| `gone`    | The own upstream was deleted, but nothing proves that the work landed |
| `new`     | No unlanded commits, and no sign that it ever had work                |
| `local`   | Has unlanded commits and no own upstream                              |
| `tracked` | Has unlanded commits and an own upstream                              |

A branch without unlanded commits had work of its own if its reflog shows a commit that was made on it, or if its own upstream is gone. A fast-forward is not a commit, and what a copy (`git branch -c`) took over from its source does not count. If `git reset`, `git branch -f`, a forced fetch or push, or `git update-ref` took the branch off commits that no target contains, and no commit was made on it since, it is `new`, and the output shows the last of those commits:

```
new      feature/search  (took off 1a2b3c4d5e6f)
```

Only reachability decides so far: a branch that landed by a squash or a rebase shows as `gone`, `local` or `tracked`.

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

Names are as git has them: remove control characters before you print them in a terminal.

### Exit codes

| Code | Meaning                                                                                                   |
| ---- | --------------------------------------------------------------------------------------------------------- |
| 0    | Success                                                                                                   |
| 1    | A branch was skipped or a remote was not fetched (the list is still printed), or the repository cannot be judged (nothing is printed) |
| 2    | Wrong arguments                                                                                           |

A repository cannot be judged when it is a shallow clone, has no remote or no target, or when git is older than 2.17. The message says what fixes it.
