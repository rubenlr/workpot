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

In the table, the questions and the messages, a character of a name that is invisible, or that changes the order in which characters are shown, is printed by its code, such as `\u{200b}`, so that the name cannot pass for that of another branch.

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

Each one is printed as soon as the branch is gone, not at the end of the run. With `--json` it goes to stderr, and the report on stdout holds it too. Ctrl-C, `SIGTERM` or a closed terminal (`SIGHUP`) during a delete waits until the branch is printed; a second Ctrl-C or `SIGTERM` does not wait. Run the command soon: without the branch and its reflog, git removes the commits after a while.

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

## `git base`

Shows the bases of a branch or commit: the branch that it was created from, and those that were merged into it later. It never uses the network and writes nothing, so it reads the remote branches as they were last fetched.

```bash
git base                        # the current branch
git base feature/search         # another branch, a remote branch or a commit
git base -C ~/code/api HEAD     # another repository
git base -v                     # every base, and how it was found
git base --json                 # for scripts
```

It prints the names of the top bases, one per line, in the order in which they are merged. Each name is one that git reads as that base: it is the full ref name, such as `refs/heads/parser`, when a tag or another branch has the short one too, or when it starts with `-`. Most branches have one. A top base is one that no other base of the branch is built on: the lower ones arrive through it.

The answer comes from the reflog where there is one. Without it, as in a clone or for an old branch, it is the best that the commits tell, and it can be wrong without a doubt being raised: `git config branch.<name>.base <base>` settles it.

### Bases

| Word        | Meaning                                                                                                          |
| ----------- | ---------------------------------------------------------------------------------------------------------------- |
| Source      | The branch that it was created from. It stays a base when it moves on                                            |
| Joined      | A branch that was merged into it later                                                                           |
| Fork commit | The last commit that it shares with a base. What follows is its own work                                         |
| Behind      | A top base that lacks commits of a base below it. The branch does not get those directly; `-v` says how many     |

A protected branch has no base. A finished base, one whose work landed, is replaced by its own bases. Target and protected mean what they mean for [`git leftovers`](#words), and the two `workpot-git` keys apply.

`-v` prints one block for each base:

```
origin/release/2.0  (top)
  found: merged in with c7984fe287f5
  fork: 570126257128
  bases below: origin/main
  behind: origin/main by 1 commit
```

Warnings, notes (such as a merged branch that no longer exists) and doubts go to stderr.

### Ambiguous bases

When two readings are possible, or an explicit base is missing, nothing is printed on stdout and the exit code is 3; `-v` and `--json` still show the bases that are sure. The candidates are listed, with commands for a POSIX shell that settle the doubt:

```
ambiguous: which branch it was created from
  candidate: parent
  candidate: origin/main
set the base with one of:
  git --git-dir='/code/api/.git' config --replace-all 'branch.child.base' 'parent'
  git --git-dir='/code/api/.git' config --replace-all 'branch.child.base' 'origin/main'
```

The values of `branch.<name>.base` are the whole list of bases, and nothing is added to them. So each command sets every base that is sure, and then one candidate. With more than one doubt about a branch, run one command of the first, and then one of each other: those add to what the first one set, and do nothing when run before it. Where the doubt is about a branch below yours, the command sets the bases of that branch. Only a local branch has such a key.

In a name, a character that is invisible, or that changes the order in which characters are shown, is printed by its code, such as `\u{200b}`, so that the name cannot pass for that of another branch. `--json` has the names as git has them.

### JSON

Stdout holds one object, also for the exit codes 3 and 4. Every key is always there; a value that does not apply is `null`. `schema` changes when a key goes away or gets another meaning.

| Key         | Holds                                                                                  |
| ----------- | -------------------------------------------------------------------------------------- |
| `schema`    | `1`                                                                                    |
| `status`    | `found`, `ambiguous`, `no-base` or `protected`                                         |
| `branch`    | The local branch that was asked about, else `null`                                     |
| `commit`    | The commit that was asked about                                                        |
| `bases`     | Objects, in the order in which they are merged; see below                              |
| `doubts`    | Objects with `doubt`, `name`, `merge`, `candidates` and `settle`; see below            |
| `unordered` | Groups of branches that are each other's base                                          |
| `notes`     | Objects with `note`, `name`, `by` (`config` or `caller`), `merge` and `path`           |
| `unjudged`  | Branches that could not be judged, with `name` and `reason`                            |

A base has `name`, `ref` (the full ref name, which is what to merge), `commit`, `fork`, `reason`, `merge` (the commit that brought it in, for `joined`), `top`, `below` (the names of the bases below it), `behind` (objects with `name` and `commits`) and `finished` (finished branches that were passed over to get to it).

| `reason`          | The base is                                                     |
| ----------------- | --------------------------------------------------------------- |
| `config`          | Named by `branch.<name>.base`                                   |
| `caller`          | Named by the program that asked the library                     |
| `created-from`    | What the reflog says that it was created from                   |
| `contained`       | A parent that it contains                                       |
| `finished-parent` | A parent whose work landed, while its own did not               |
| `target`          | The target that it left last                                    |
| `default-on-tie`  | The default branch, because several targets are equally near    |
| `joined`          | Merged into it                                                  |

A doubt is `source` (which branch it was created from), `merge` (which branch the commit `merge` brought in), `ref` (which ref `name` means), `order` (whether another base is below `name`) or `finished` (whether `name` is finished). `candidates` are objects with `name`, `ref` and `fork`. `settle` holds objects with `branch` (whose bases are set), `base` (what is added), `command` and `adds`: `true` for a command of a further doubt about the branch, which is run after one of the first.

A note is `explicit-gone`, `explicit-itself`, `source-gone`, `merged-gone`, `no-common-history` or `cycle`.

### Exit codes

| Code | Meaning                                                                        |
| ---- | ------------------------------------------------------------------------------ |
| 0    | The bases are shown                                                            |
| 1    | The repository cannot be judged, or another error; nothing is printed on stdout |
| 2    | Wrong arguments                                                                |
| 3    | A base is in doubt or missing, or two branches are each other's base           |
| 4    | There is no base, as for a protected branch                                    |

## `git catchup`

Brings the current branch, or with [`--all`](#all-branches) every open one, up to date: first with its own upstream, then with its [bases](#git-base), by merging, or with `--rebase` by rebasing. It acts at once, without a question. A merge that would conflict is not started, a merge or rebase that fails is undone, and nothing is pushed without `--push`.

```bash
git catchup              # fetch, update, merge the bases
git catchup --push       # and push the branch
git catchup --dry-run    # show what would happen
git catchup --rebase     # rebase instead of merging
git catchup --rebase --push --force-with-lease
git catchup --no-fetch   # use the remote branches as they were last fetched
git catchup --all        # every open branch, each after its bases
git catchup --json       # for scripts
git catchup -C ~/code/api
```

```
feature/search
  updated from origin/feature/search (fast-forward)
  merged origin/main
  pushed
```

It [fetches](#fetch) first, as `git leftovers` does. `--dry-run` fetches too, and changes no branch, no file and no object of yours. Its fetch prunes like any other: a parent branch that was only on the remote and is deleted there still counts in the run that prunes it, and no longer in the next one, so a run after a dry run does not know it.

One run at a time changes a work tree; a second one says so and changes nothing.

### Steps

1. **Update** from the own upstream, the one with the same name, if it still exists. A branch that is only behind is fast-forwarded; when both have moved on, the upstream is merged. Nothing happens when the upstream has nothing that the branch never had. Like `git pull`, a fast-forward brings back commits that you dropped with `git reset` and never pushed away, when the remote has added commits on top of them. The branch is skipped when:
   - somebody has taken commits off the upstream that the branch still has, by a forced push for example. When all its commits were on the remote once, the message has the `git reset --hard` that takes what is there now.
   - the branch was rewritten after it was pushed, and the upstream has new commits.
2. **Merge** the top bases, one after the other, in the order of [`git base`](#bases). A base that the branch contains, or that a later one contains, needs no merge. A base that is behind a base below it is merged as it is, with a note. A parent branch that the fetch of this run has deleted still counts.
3. **Push**, with `--push`.

Every merge is simulated before anything changes, with your merge drivers, attributes and rename settings. Each merge is made with your `git merge`, so your hooks and your signature apply; `--ff`, `--no-squash`, `--commit` and `--strategy=ort` override settings such as `merge.ff` and `branch.<name>.mergeOptions`. Your `rerere` records nothing.

### Rebase

`git catchup --rebase` takes the same two steps with a rebase in place of each merge. When both the branch and its upstream have moved on, the commits that only the branch has are replayed onto the upstream. Then the branch is moved onto its base with `git rebase --onto <base> <fork commit>`, where the [fork commit](#bases) is the last commit that belongs to the base. So the commits of a parent that has landed are not made a second time:

```text
$ git catchup --rebase --push --force-with-lease
child
  rebased onto origin/main (1 commit)
  left out c408c068edf5 Add the parser: of a parent that has landed
  left out bcd0d3404c49 Test the parser: of a parent that has landed
  pushed
```

Conflicts are not predicted: git tries the rebase, and on a conflict the branch goes back to where it started. `--dry-run` shows what would be replayed and left out; which commits become empty is only known when git runs.

The branch is skipped when:

- it, or its upstream, has a merge commit that has not landed: a rebase would flatten it.
- it has several top bases, explicit ones too: a rebase goes onto one.
- **it cannot be shown that the commits to replay are its own.** The reflog of the branch has to show each one: committed, cherry-picked or applied on the branch, replayed by a rebase of it, or brought from its own upstream while it was here. Commits made on a protected local branch count, as they were moved from there. A branch that came from a clone, or was created on top of another branch, has commits that no reflog shows, and so has one whose entries have expired (`gc.reflogExpire`, 90 days by default). The message lists them and prints the `git rebase --onto` to run by hand; once you have, the reflog shows what the branch is made of.
- a commit would be left out that may not be. A commit is only left out when the base has it, when the new base has exactly the same change (whitespace counts), or when it belongs to a parent that has landed or that an amend or a rebase has rewritten.
- `core.logAllRefUpdates` is off.
- the branch has commits of a target that its upstream does not have, as after a fast-forward to `main`, and the upstream has new commits: a rebase would copy them. `git catchup` without `--rebase` merges instead.

Every commit that is left out is listed.

After the rebase the result is compared with what was to be replayed: each commit has to be there with its author, its message and the change that applying it gives without your merge drivers and attributes. When a hook such as `prepare-commit-msg`, `commit.cleanup`, a merge driver or an attribute such as `merge=union` made something else, the branch goes back to where it started. So it does for a commit message that is not UTF-8, which git encodes anew. Your hooks and your signature apply. These settings do not count: `rebase.*`, `commit.cleanup`, `core.commentChar`, `rerere.enabled`, `merge.renames`, `merge.directoryRenames`, `merge.renormalize` and `submodule.recurse`.

`git rebase --abort` would reset the work tree hard, so the way back does not use it: what the rebase staged is taken out, the start commit is checked out as `git switch` would, `HEAD` is put on the branch again, and the rebase is forgotten with `git rebase --quit`. When that cannot be done without overwriting something, the rebase stays in progress and the message says so; `git rebase --abort` then ends it and resets the index and the files, so keep first what you want of them. Commits that something else made during the rebase are not thrown away either. `post-rewrite` runs for a rebase that is taken back afterwards, and `refs/notes` that `notes.rewriteRef` copied stay. As with `git rebase`, a copy is signed only with `commit.gpgSign`, and takes notes along only with `notes.rewriteRef`.

`--push` alone stays a plain push. When the push would replace commits of the upstream, the branch is left alone, and the message asks for `--force-with-lease`. With it, the push replaces the upstream only when a rebase rewrote its commits, in this run or in an earlier one that the reflog shows, and only if it is still at the commit that was checked (`--force-with-lease=refs/heads/<branch>:<commit>`). An amend or a reset is not forced, and nothing is forced when commits that the branch had were removed from the upstream. `--force-with-lease` needs `--push` and `--rebase`.

### When a branch is skipped

Nothing of it changes, and the message says why:

| Situation | What helps |
| --- | --- |
| Changed or staged files | Commit or stash them |
| Changes hidden with `--assume-unchanged` or `--skip-worktree`; in a sparse checkout, only for files on disk | `git update-index --no-assume-unchanged` or `--no-skip-worktree` |
| An ignored or untracked file at a path that a merge brings in | Move it |
| A file takes the place of a submodule whose folder is not empty, as git would remove it with everything in it | Commit and push what is in it, then `git submodule deinit` |
| A merge, rebase, cherry-pick, revert or bisect in progress | Finish or abort it |
| Another worktree has the branch checked out too, or is rebasing it, as after `git worktree add --force`: moving the branch would leave that worktree behind | Switch to another branch there |
| The branch is protected, or has no base | |
| A base is ambiguous or missing | Set it, with the commands that are printed |
| No common history with the base or the upstream | |
| A merge would have conflicts | Merge yourself and resolve them |

Untracked files that no merge touches are no hindrance.

The command stops with a message in a bare repository (run it in one of its worktrees), without `user.name` or `user.email`, and where the repository cannot be judged (see [exit codes](#exit-codes)). Without `--all` it also stops on a detached `HEAD` and on a branch without commits.

A message that names files lists up to 10 of them under their folders. A folder of more than three parts is shortened in the middle, such as `app/src/…/logging/`. More files than that are only counted. For changes that are not committed, the counts and lines are those of `git diff HEAD`, with added green and removed red when `color.ui` allows colours and `NO_COLOR` is not set:

```text
skipped feat: there are changes that are not committed; commit or stash them first:
  23 files: 4 added, 2 removed, 17 changed; +310 -95 lines
```

### Back to the start

When the repository changes between the look and the run, for example by a commit from another terminal, nothing is done, and the output says so.

When a step fails, for example because a hook does, and when you press Ctrl-C, send `SIGTERM` or close the terminal (`SIGHUP`), the branch goes back to the commit it started at, with the update and the merges before. Nothing that is not committed is overwritten on the way. So the branch can stay where it is, and the message says so, when:

- a file that is not tracked, an ignored one too, or a change of yours is in the way.
- a change to a file that the merge does not touch is staged while it runs, by a hook or by you.
- a hook or another program has moved the branch or switched to another one. Its commits stay.

Some things are not taken back:

- what a hook did outside the repository, and files that it changed: those are listed.
- files that git had written when it failed or was killed in the middle of a checkout, for example for a filter that fails: those that are not tracked are listed with the changed ones.
- an ignored file that appears while a merge runs, at a path that the merge brings in, is overwritten by `git merge`. A file that is there before is seen.
- the rest of the way back, when you press Ctrl-C (or send `SIGTERM`) a second time: that ends the command at once. A second `SIGHUP` does not. A signal that the command was started to ignore, as with `nohup`, stays ignored.

The commit at which the branch started is printed, and `git reflog` has every step.

### Push

The branch is pushed to its own upstream, and nowhere else, with a plain `git push <remote> refs/heads/<branch>:refs/heads/<branch> --no-follow-tags`; `push.default`, `remote.pushDefault` and `pushRemote` do not count. It is not pushed when it has no upstream of its own, when the upstream was deleted or has commits that the branch does not have, and when the remote could not be fetched. Right before the push the remote is asked again: a branch that was changed or deleted there during the run is not pushed to, so that a plain push cannot bring back what was removed meanwhile, or create the branch anew. `--no-fetch --push` is refused. When a push fails, the local result stays.

To see whether commits were taken off a remote branch, `git catchup` reads its reflog. An amend, a reset and a new commit, a rebase or a filter replace commits with what can be copies of them. So a branch is not pushed, with or without `--rebase`, when commits that any of its replaced tips had were removed from the upstream.

The same holds for what a branch is built on. A branch is not pushed when the push would publish commits, or copies of them, that were removed from the upstream of a local base, or of a base of that one: a merge of `parent`, or a rebase onto it, would otherwise bring back what somebody took off `origin/parent`. A removed commit counts no more when its change is on that upstream again, or on a target. The message names the base; look with `git log origin/parent..parent`, take the commits out of both branches, or push by hand. Only what the reflog of the base's upstream shows counts: where it cannot tell, the base does not hold the push back.

That ends when you take what is on the remote: the reflog of the branch shows that it was put on a tip that its upstream had then or has now, by `git reset origin/<branch>` for example, with no commit of its own on top. What was replaced before that counts only when a commit that would be pushed carries something of a removed commit, because `git reset --soft` and a new commit look the same in the reflog as new work. The push is refused when such a commit has

- the content of a file that a removed commit added or changed, at any path, or its deletion of a file or change of mode at the same path,
- in a text file, a line that a removed commit added to that file, of 12 characters or more without the space around it,
- or the author, author date and message of a removed commit,

and neither the upstream nor a target has that now. This is a sign, not a proof. Removed work that you write again in other words, as shorter lines, in a renamed and edited file, or as an edit of a binary file or of a text file over 1 MiB, is not recognised. New work that happens to repeat a removed line is refused: look, then push by hand. Until the branch was on such a tip, the refusal stays until the reflog entries of the replaced tips expire.

Git deletes that reflog with the branch. So when the oldest entry that is left created the remote-tracking branch, and was no push from here, and your branch had commits by then that are neither on the upstream nor in a target, it cannot be known whether they were removed. The local steps are done and the branch is not pushed; the message has the `git push` to run by hand if nothing was removed.

What the reflogs do not tell stays unseen:

- entries expire, after `gc.reflogExpireUnreachable` (30 days) for a commit that was removed. A removal whose entry is gone cannot be seen.
- with `core.logAllRefUpdates=false` only what the fetch of this run changed is known, so nothing is pushed.

### All branches

`git catchup --all` catches up every open local branch, with `--rebase`, `--push`, `--force-with-lease`, `--dry-run` and `--no-fetch` as for the current one. Everything said above holds for each branch.

```text
$ git catchup --all
skipped search: merging origin/main has conflicts; merge it yourself to resolve them:
  src/
    query.rs
skipped search-ui: it is built on search, which was not caught up
parser
  merged origin/main
parser-tests
  merged parser
up to date: docs
left out: main (protected), old (finished), review-42 (only commits of others)
```

**Order.** Each branch comes after all its bases, the joined ones too, also when they are only reached through a branch that is not worked on. The start, the bases and the fork commits of every branch are recorded before the first change, as moving a parent changes what git can tell about its children. When a parent is moved, its child is merged with, or rebased onto, the new tip, with the fork commit that was recorded; the old commits of a parent that was rebased count as rewritten. A dry run takes the same decisions, with simulated commits in place of the new tips. With `--rebase`, whether a rebase has conflicts and which commits become empty is only known when git runs.

**Left out**, and named in one line: protected branches, finished ones, those without commits that have not landed, and those whose unlanded commits are all by other authors, such as a branch that was checked out for a review. Authors are compared with `user.email` and `author.email` (and what git would write now), without regard to case, through your mailmap. A merge commit of yours does not make a branch yours while others wrote the rest. Nor do the commits of its bases: a branch that somebody else started on one of yours is left out. A commit of theirs that you cherry-picked or rebased yourself counts as your work.

**Skipped**, with what is built on it, and the exit code is 1: a branch with an ambiguous base, branches that are each other's base, and any branch that is skipped or fails for one of the reasons above.

**Where a branch is worked on:**

| Branch | What happens |
| --- | --- |
| The current one, clean | In place |
| The current one, with changes | Skipped |
| Has a clean worktree | There; the worktree stays |
| Has a worktree with changes, or with a merge, rebase or bisect in progress | Skipped |
| Has a worktree that is locked, or missing on disk | Skipped |
| Has no worktree | In a temporary worktree, which is removed at the end. Only when there is something to do in it |

A branch that needs a temporary worktree is also skipped when the repository has submodules, and when `core.hooksPath` is a relative folder with hooks that a fresh checkout of the branch does not have, as git would run none there without saying so. It is skipped as well when git has other settings in the temporary worktree than in yours, as with `includeIf "gitdir:"` or `git config --worktree`, so that no commit gets another author and no hook is left out. A dry run cannot see this.

**Temporary worktrees** are full checkouts in `.git/workpot-git-catchup-worktrees/`, which only you can read. They have the tracked files only, with your sparse checkout and your filters, such as Git LFS. Your hooks run there, `post-checkout` too when the worktree is made: none is skipped. A hook that needs files that are not tracked, such as `.env` or installed packages, fails, and then the branch is taken back: switch to it and run `git catchup` there. A hook that does nothing when such files are missing cannot be seen. When a branch cannot be taken back in a temporary worktree, the worktree is kept and its path is printed. Ctrl-C, `SIGTERM` and `SIGHUP` take back the branch at work, remove its worktree and skip the rest. A worktree of a run that is still going is never touched. That includes a run that was killed while the git, or a hook, that it had started goes on: the next run skips that branch, and says so, until it has ended.

The next run of `git catchup` removes what a crash has left when it is clean and on a branch. One with changes or untracked files, or on no branch, as in the middle of a rebase, is never removed, also when git was stopped while it worked there: it is kept and named, with the command that removes it. Files that git ignores do not count, and are removed with the worktree. A folder that git never registered as a worktree is removed only when it holds nothing but the `.git` file that git writes first. A worktree of a run that is still going is never touched. What no run made in `.git/workpot-git-catchup-worktrees/` is left alone, and when that folder is a link, no temporary worktree is made or removed.

**Push.** With `--push`, each branch is pushed to its own upstream right after it is caught up, its bases first, so a run that is stopped leaves whole branches on the remote; the next run finishes. When the push of a branch does not happen, what is built on it is caught up and not pushed, so that commits that were held back there are not published. A branch without an upstream of its own holds nothing back: what is built on it is pushed, with the commits that it has of that branch. A branch that has commits that were never pushed is pushed too, also when nothing was merged. `--rebase --push` without `--force-with-lease` skips each branch that is pushed and would be rewritten, with what is built on it. While a parent that was rebased is not pushed, a later run can find the base of its child ambiguous, so that after a push that failed, a stack can take one run for each level.

One `git catchup --all` runs at a time in a repository.

### JSON

Stdout holds one object. Every key is always there, except `left_out`, `fork` and `replay`, which only a rebase has; a value that does not apply is `null`.

| Key | Holds |
| --- | --- |
| `schema` | `1` |
| `status` | `done`, `planned` (a dry run), `skipped`, `failed` or `stale` (the repository changed after it was looked at, and this run changed nothing) |
| `branch` | The current branch; `null` during a rebase |
| `start`, `head` | The commit that the branch started at, and where it is. `head` is `null` when that is not known |
| `steps` | Objects with `source` (`upstream` or `base`), `name`, `ref`, `commit`, `fast_forward` and `done`. A rebase onto `commit` also has `fork` and `replay`, the commits after it |
| `notes` | Objects with `note` (`contained`, `through` or `behind`), `name`, `other` and `commits` |
| `skipped` | `null`, or an object with `reason` and `message`. `reason` is `in-progress`, `changed`, `hidden-changes`, `protected`, `no-base`, `ambiguous`, `checked-out-elsewhere`, `removed-upstream`, `rewritten`, `no-common-history`, `in-the-way` or `conflict`; a rebase adds `no-reflog`, `several-bases`, `merge-commits`, `target-commits`, `uncertain-commits`, `would-lose` or `needs-lease`; a run over all branches adds `built-on-skipped`, `each-others-base`, `locked-worktree`, `still-at-work`, `missing-worktree`, `submodules`, `hooks-not-in-worktree`, `no-worktree`, `moved`, `unjudged` or `stopped` |
| `failure` | `null`, or an object with `with` (what was merged), `message`, `restored`, `left` (why it could not be taken back) and `changed` (files that differ) |
| `push` | An object with `status` (`not-asked`, `planned`, `pushed`, `up-to-date`, `not-pushed` or `failed`) and `reason`; with `base`, the branch below, when commits that were removed from its upstream hold the push back |
| `settle` | The commands that settle ambiguous bases, as in [`git base`](#json-1) |
| `left_out` | Only with `--rebase`: the commits that are not in the result, with `commit`, `subject` and `reason` (`finished-parent`, `rewritten-parent` or `empty`) |
| `unfetched` | Remotes that were not fetched, with `name` and `reason` |

With `--all` the object holds `schema`, `unfetched`, and:

| Key | Holds |
| --- | --- |
| `branches` | One object per branch that was looked at, in the order of the run, with the keys above except `schema` and `unfetched`, and with `worktree` and `kept` |
| `worktree` | `current`, `temporary`, the folder of the worktree of the branch, or `null` for a branch that was skipped before that was looked at |
| `kept` | The folder of a temporary worktree that was not removed, as it holds something, or `null` |
| `left_alone` | Objects with `name` and `reason` (`protected`, `finished`, `no-unlanded-commits` or `other-authors`) |

### Exit codes

With `--all` the code is 0, 1 or 2: 1 when any branch was skipped, a step or a push failed or was not possible, or a remote was not fetched. Branches that are left out do not count. The codes 3 and 4 are not used, as one code cannot say it of many branches.

| Code | Meaning |
| ---- | ------- |
| 0 | The branch is up to date |
| 1 | It was skipped, a step or the push failed or was not possible, the repository changed during the run or cannot be judged, or a remote was not fetched |
| 2 | Wrong arguments |
| 3 | A base is in doubt or missing |
| 4 | There is no base, as for a protected branch |
