# Service API

The Workpot service answers requests on a Unix socket and tells what changes in the catalog. The CLI uses this API, and so can your own program. For scripts, [`--json`](json-output.md) is easier.

## Connection

- **Socket**: `workpot.sock` beside the database (`workpot paths` prints where that is), or the path in `WORKPOT_SOCKET`. Only its owner can open it. Before you send anything, check that the process at the other end belongs to you, as the CLI does.
- **The service runs only when somebody has started it.** Any CLI command that needs the catalog does that; so does `workpot serve`.
- **Format**: one JSON object per line, UTF-8, in both directions. A line ends with `\n`, and a request line holds at most 1 MiB. Lines of the service can be longer.
- **Order**: a connection answers its requests one by one, in order. Use another connection to run requests side by side.

```bash
echo '{"protocol":1,"id":1,"method":"service.hello"}' | nc -U "$SOCKET"
```

### Requests and answers

| Key        | Type    | Meaning                                                              |
| ---------- | ------- | -------------------------------------------------------------------- |
| `protocol` | integer | Version of the protocol that you speak: `1`                          |
| `id`       | integer | Your number for the request, 0 or more. The answer repeats it        |
| `method`   | string  | See [methods](#methods)                                              |
| `params`   | object  | Parameters of the method. Can be left out when the method needs none |

The answer has the `id` and either `result` or `error`:

```json
{ "id": 1, "result": { "service_version": "0.1.0", "protocol": 1, "pid": 4711, "started_at": 1766650000 } }
{ "id": 2, "error": { "code": "not_found", "message": "repository not found: /code/api", "detail": "/code/api" } }
```

`id` is `null` when the service could not read the one of the request. An error has these keys:

| Key               | Type    | Meaning                                                                           |
| ----------------- | ------- | --------------------------------------------------------------------------------- |
| `code`            | string  | See [error codes](#error-codes)                                                   |
| `message`         | string  | For people. The wording can change                                                |
| `detail`          | string  | Only the part that names the problem. Left out when there is none                 |
| `service_version` | string  | Only with `unsupported_protocol`: version of the service                          |
| `protocol`        | integer | Only with `unsupported_protocol`: version of the protocol that the service speaks |

### Versions

- The protocol has one version number, now `1`. The service answers any other with `unsupported_protocol`, and says which one it speaks. It changes when a key or a method goes away or gets another meaning, or a new parameter is required.
- New methods, optional parameters, keys, error codes and events come without a new version. So **ignore events and keys that you do not know**, and treat an unknown error code like `internal`.
- The service ignores parameters that it does not know. A service that is older than your program answers a new method with `unknown_method`. After an upgrade, the old service runs until somebody stops it.
- The shape of requests and answers, and `service.shutdown`, stay the same in every version, so that you can always stop a service.

### Limits

| What                                                                                                     | Limit      |
| -------------------------------------------------------------------------------------------------------- | ---------- |
| Connections that send requests                                                                           | 64         |
| Subscribers. They do not count as one of the 64                                                          | 16         |
| Time to send the next complete request, after which you are disconnected                                 | 30 seconds |
| Time in which you read nothing while the service has something to send, after which you are disconnected | 30 seconds |
| Events that wait for one subscriber                                                                      | 1 MiB      |

Beyond the 64 connections, 4 more are open for `service.shutdown` alone. So clients that only stay connected cannot keep a service from being stopped.

When the service stops, it closes idle connections and subscribers at once. Running requests get 5 seconds to end; the connection is closed after that.

## Methods

- **`{}`** as parameters or result means an object without keys that matter.
- **`REPO`** stands for two parameters that name a repo:
  - `repo` (string): absolute path, alias or name, or a repo of a remote source.
  - `path` (string, optional): where `repo` leads when it is a relative path, as an absolute path. If the catalog has a repo there, it wins over aliases and names.
- Paths must be absolute, because the service has another working directory than you.
- A parameter with `or null` must be there, also when it is `null`.
- Times are integers: seconds since 1970-01-01 UTC.
- Names, notes, descriptions and error texts come from people, `git` and hosts. Treat them as untrusted text. An error text can hold a URL with a password; do not pass it on unread.

| Method                | Parameters                                                                                                     | Result                                                                                                                                                                                                           |
| --------------------- | -------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `service.hello`       | `{}`                                                                                                           | `service_version`, `protocol`, `pid`, `started_at`                                                                                                                                                               |
| `service.shutdown`    | `{}`                                                                                                           | `{}`. Stops the service. The connection is closed once the catalog is free for another service                                                                                                                   |
| `service.paths`       | `{}`                                                                                                           | `config` and `database`: the files in use                                                                                                                                                                        |
| `service.status`      | `{}`                                                                                                           | `sync`, `catalog`, `merge_request_hosts`, `notifications` and `problems`, as in [`workpot status --json`](json-output.md#workpot-status---json). Answers at once, also while a sync runs                         |
| `config.get`          | `{}`                                                                                                           | The configuration in use, with the keys of [`config.toml`](../SETTINGS.md). What the file leaves out has its default                                                                                             |
| `repos.list`          | `{}`                                                                                                           | `repos`: array of [repos](#repo)                                                                                                                                                                                 |
| `repos.list_uncloned` | `{}`                                                                                                           | `repos`: array of [remote repos](#remote-repo) that are not cloned                                                                                                                                               |
| `repos.add`           | `path` (string)                                                                                                | The new [repo](#repo)                                                                                                                                                                                            |
| `repos.remove`        | `path` (string)                                                                                                | `{}`. Leaves the files alone, and excludes the repo from later scans                                                                                                                                             |
| `repos.convert`       | `path` (string), `to` (`bare` or `local`), `dry_run` (boolean)                                                 | See [conversion](#conversion)                                                                                                                                                                                    |
| `repos.resolve`       | `REPO`                                                                                                         | `path` (string): its path in the catalog, or where a clone would go                                                                                                                                              |
| `repos.clone`         | `repo` (string): a repo of a remote source                                                                     | `local_path` (string), and `already_cloned` (boolean): nothing was done                                                                                                                                          |
| `repos.prepare_open`  | `REPO`                                                                                                         | `path`: its path in the catalog, `folder`: what to open, `launch_cmd`: the configured command with `{path}`. Clones the repo first if its source has the policy for that                                         |
| `repos.mark_opened`   | `path` (string), as `repos.prepare_open` returned it                                                           | `{}`                                                                                                                                                                                                             |
| `repos.set_pinned`    | `REPO`, `pinned` (boolean)                                                                                     | `{}`                                                                                                                                                                                                             |
| `repos.set_alias`     | `REPO`, `alias` (string or null)                                                                               | `{}`                                                                                                                                                                                                             |
| `repos.set_notes`     | `REPO`, `notes` (string or null)                                                                               | `{}`                                                                                                                                                                                                             |
| `repos.pull`          | `REPO`, `branch` (string or null)                                                                              | `branch`, `folder`: the worktree it ran in, `output`: the end of what the command printed. `null` as branch stands for the one that is checked out                                                               |
| `repos.push`          | `REPO`, `branch` (string or null)                                                                              | As `repos.pull`                                                                                                                                                                                                  |
| `branches.list`       | `REPO`                                                                                                         | `branches`: array of [branches](#branch), also the hidden ones                                                                                                                                                   |
| `branches.set_hidden` | `REPO`, `branch` (string), `hidden` (boolean)                                                                  | `{}`                                                                                                                                                                                                             |
| `branches.switch`     | `REPO`, `branch` (string)                                                                                      | `folder` (string): the worktree that has the branch now                                                                                                                                                          |
| `sync.full`           | `prune_local` (boolean, optional): see [pruning](#pruning)                                                     | `remote`: result of `sync.remote`, `local`: result of `sync.local`                                                                                                                                               |
| `sync.local`          | `{}`                                                                                                           | `added`, `removed`, `skipped`, `git_refreshed` and `git_errors` (integers), `warnings` (array of strings)                                                                                                        |
| `sync.remote`         | `prune_local` (boolean, optional): see [pruning](#pruning)                                                     | `sources`, `skipped_ttl`, `indexed`, `added`, `gone`, `cloned`, `pruned` and `errors` (integers), `source_errors`: array of objects with `source` and `message`. With `prune_local`, also an object of that name |
| `mrs.list`            | `{}`                                                                                                           | The open [merge requests](#merge-requests) as the hosts have told them last. Answers at once                                                                                                                     |
| `mrs.refresh`         | `{}`                                                                                                           | As `mrs.list`, after asking the hosts. Can take a while                                                                                                                                                          |
| `remotes.list`        | `{}`                                                                                                           | `remotes`: array of [remote sources](#remote-source)                                                                                                                                                             |
| `remotes.add`         | The keys of [`[[remotes]]`](../SETTINGS.md#remote-catalog-remotes)                                             | `{}`. Does not sync                                                                                                                                                                                              |
| `remotes.set`         | `name` (string), `changes`: object with any of `clone_policy`, `include_archived`, `clone_root` and `protocol` | `{}`. `null` as `protocol` goes back to the setting of the host's CLI                                                                                                                                            |
| `remotes.remove`      | `name` (string)                                                                                                | `{}`. Clones stay                                                                                                                                                                                                |
| `excludes.list`       | `{}`                                                                                                           | `excludes`: array of strings                                                                                                                                                                                     |
| `excludes.remove`     | `glob` (string)                                                                                                | `{}`                                                                                                                                                                                                             |
| `roots.list`          | `{}`                                                                                                           | `roots`: array of strings                                                                                                                                                                                        |
| `roots.add`           | `path` (string)                                                                                                | As `sync.local`: it syncs                                                                                                                                                                                        |
| `roots.remove`        | `path` (string), `skip_prune` (boolean): keep its repos until the next sync                                    | `{}`                                                                                                                                                                                                             |
| `tags.list`           | `REPO`                                                                                                         | `tags`: array of strings                                                                                                                                                                                         |
| `tags.add`            | `REPO`, `tag` (string)                                                                                         | `{}`                                                                                                                                                                                                             |
| `tags.remove`         | `REPO`, `tag` (string)                                                                                         | `{}`                                                                                                                                                                                                             |
| `events.subscribe`    | `{}`                                                                                                           | `seq` (integer): number of the last event before the stream. See [events](#events)                                                                                                                               |
| `db.reset`            | `{}`                                                                                                           | `database`: path of the catalog, `deleted`: array of the files that were deleted. The configuration stays                                                                                                        |

**Waiting.** Syncs run one at a time. A sync that is asked for while the same one runs gets the result of that one, unless it has `prune_local`; the one that the service runs on its own stops instead and lets it start. `repos.pull`, `repos.push`, `branches.switch` and `repos.convert` take turns on the same repo. `db.reset` waits for all running requests. If you disconnect while a pull, push, switch, conversion, `roots.add` or `db.reset` still waits for its turn, it does not start. Whatever has begun goes on, and so does a waiting sync, unless it is one with `prune_local`.

### Pruning

`prune_local: true` makes this one sync delete the local clones whose repo was deleted on its host, as [`workpot sync --prune-local`](sync.md#deleting-clones-of-deleted-repos---prune-local) does. Without it, no sync deletes clones. Such a sync shares its run with no other one, not even with one that prunes as well.

The result of `sync.remote` then has the key `prune_local`, also when there was nothing to delete:

| Key       | Type             | Meaning                                                                                  |
| --------- | ---------------- | ---------------------------------------------------------------------------------------- |
| `deleted` | array of strings | Paths of the clones that this sync has deleted                                           |
| `missing` | array of strings | Paths of clones whose folder was not there. They are only removed from the catalog       |
| `kept`    | array of objects | Other clones whose repo is gone from the host: `path`, and `reason`, which is for people |

- **When the key is missing,** the service is older than this parameter and has ignored it. Tell your user to restart the service.
- When `sync.full` fails after the clones were deleted, the `message` of the error lists them.
- When you disconnect, no further clone is deleted.

### Repo

| Key                | Type             | Meaning                                                                              |
| ------------------ | ---------------- | ------------------------------------------------------------------------------------ |
| `path`             | string           | Absolute path of the checkout or the bare repo. Unique                               |
| `name`             | string           | Folder name                                                                          |
| `registered_at`    | integer          | When it came into the catalog                                                        |
| `source`           | string           | `scan` or `manual`                                                                   |
| `git_common_dir`   | string           | Git directory that all its worktrees share                                           |
| `branch`           | string or null   | Current branch, the short commit id without one, or `unborn` before the first commit |
| `head_commit`      | string or null   | Id of the current commit. `null` before the first one                                |
| `is_dirty`         | boolean or null  | Whether tracked files have uncommitted changes. `null` for a bare repo               |
| `ahead`            | integer or null  | Commits that the upstream does not have. `null` without an upstream                  |
| `behind`           | integer or null  | Commits of the upstream that the branch does not have. `null` without an upstream    |
| `git_refreshed_at` | integer or null  | When the git state was last read                                                     |
| `git_state_error`  | string or null   | Why it could not be read                                                             |
| `last_opened_at`   | integer or null  | When it was last opened with Workpot                                                 |
| `pinned`           | boolean          | Whether it is pinned                                                                 |
| `pin_order`        | integer or null  | Its place among the pinned ones                                                      |
| `notes`            | string or null   | Notes of the user                                                                    |
| `tags`             | array of strings | Tags, without `#`                                                                    |
| `alias`            | string or null   | Display name                                                                         |

### Remote repo

| Key              | Type           | Meaning                                                      |
| ---------------- | -------------- | ------------------------------------------------------------ |
| `source_id`      | string         | Name of the remote source                                    |
| `full_path`      | string         | Path on the host, such as `acme/platform/api`                |
| `name`           | string         | Last part of it                                              |
| `web_url`        | string or null | Web page                                                     |
| `ssh_url`        | string or null | URL to clone it with SSH                                     |
| `https_url`      | string or null | URL to clone it with HTTPS                                   |
| `url_normalized` | string         | The same for all URLs of the repo                            |
| `default_branch` | string or null | Default branch                                               |
| `archived`       | boolean        | Whether it is archived on the host                           |
| `description`    | string or null | Description on the host                                      |
| `clone_path`     | string         | Where a clone goes                                           |
| `state`          | string         | `present`, or `gone` when the host does not list it any more |
| `first_seen_at`  | integer        | When a sync first found it                                   |
| `last_seen_at`   | integer        | When a sync last found it                                    |

### Branch

| Key           | Type            | Meaning                                       |
| ------------- | --------------- | --------------------------------------------- |
| `name`        | string          | Short name, without the remote                |
| `checked_out` | boolean         | Whether it is the current branch of this path |
| `tracking`    | string          | `local_only`, `local_remote` or `remote_only` |
| `ahead`       | integer or null | Commits that the upstream does not have       |
| `behind`      | integer or null | Commits of the upstream that it does not have |
| `hidden`      | boolean         | Whether the user has hidden it                |

### Merge requests

`mrs.list` and `mrs.refresh` give `hosts` and `merge_requests`, with the keys and the order of [`workpot mrs --json`](json-output.md#workpot-mrs---json). Only open ones are in there.

`mrs.refresh` polls every host at once and answers when all of them have answered or failed. It does not wait until a host is due, but it leaves out one that limits the number of requests. When a poll of a host runs already, it waits for that one. It works also when polling is turned off. A host that gives no answer is no error: look at its `state`.

### Remote source

| Key                | Type            | Meaning                                    |
| ------------------ | --------------- | ------------------------------------------ |
| `name`             | string          | Its name                                   |
| `provider`         | string          | `github` or `gitlab`                       |
| `host`             | string          | Such as `gitlab.example.com`               |
| `path`             | string          | Organization, user or group                |
| `clone_root`       | string          | Directory for its clones                   |
| `clone_policy`     | string          | `manual`, `on_open` or `auto`              |
| `repo_count`       | integer         | Repos that it has                          |
| `cloned_count`     | integer         | Those that are cloned                      |
| `gone_count`       | integer         | Repos that the host does not list any more |
| `last_run_status`  | string or null  | `ok` or `error`                            |
| `last_run_at`      | integer or null | When the last listing ended                |
| `last_run_message` | string or null  | Why it failed                              |

### Conversion

The result has one key. `converted` is an object with the paths `from` and `to`. With `dry_run`, it is `dry_run`: an object with `resolved_paths`, an array of pairs of a label and a path, and `preflight`, which is either a string or an object with one key and its details:

| `preflight`        | Details                | Meaning                            |
| ------------------ | ---------------------- | ---------------------------------- |
| `ready`            |                        | It can be converted                |
| `dirty_worktree`   | `path`                 | A worktree has uncommitted changes |
| `no_upstream`      | `branch`               | A branch has no upstream           |
| `unpushed_commits` | `branch`, `count`      | A branch is ahead of its upstream  |
| `has_stash`        |                        | There are stashed changes          |
| `unborn_branch`    |                        | There is no commit yet             |
| `detached_head`    |                        | No branch is checked out           |
| `not_in_catalog`   |                        | The catalog does not have it       |
| `wrong_layout`     | `current`, `requested` | It has the layout already          |
| `blocked`          | `reason`               | Something else is in the way       |

## Error codes

| Code                        | Meaning                                                                                         |
| --------------------------- | ----------------------------------------------------------------------------------------------- |
| `malformed_request`         | Not one JSON object with `protocol`, `id` and `method`. The service then disconnects            |
| `request_too_large`         | The line is longer than 1 MiB. The service then disconnects                                     |
| `unsupported_protocol`      | The service speaks another version of the protocol                                              |
| `unknown_method`            | The service has no such method. It may be older than your program                               |
| `invalid_params`            | The parameters do not fit the method                                                            |
| `too_many_connections`      | All connections are taken. The service then disconnects; try again later                        |
| `too_many_subscribers`      | There are as many subscribers as there can be. You can go on with other requests                |
| `stopping`                  | The service is stopping and has not started this request                                        |
| `cancelled`                 | You disconnected before the request could begin                                                 |
| `internal`                  | Nothing that you can change, for example a database error                                       |
| `not_found`                 | No such repo, exclude or remote source                                                          |
| `invalid_input`             | A value is not possible. Also when a repo name is ambiguous; the message then lists the matches |
| `invalid_path`              | The path cannot be used                                                                         |
| `not_a_git_repo`            | There is no git repo at the path                                                                |
| `already_registered`        | The catalog already has the repo                                                                |
| `watch_root_not_found`      | No such watch root                                                                              |
| `watch_root_already_exists` | The watch root is there already                                                                 |
| `limits_exceeded`           | A limit of the configuration is reached                                                         |
| `pin_cap_exceeded`          | As many repos are pinned as the configuration allows                                            |
| `sync_cap_exceeded`         | The sync would bring more repos than `limits.max_repos`. Nothing was changed                    |
| `conversion_preflight`      | The repo cannot be converted now. Nothing was changed                                           |
| `conversion_failed`         | The conversion began and failed                                                                 |
| `clone_failed`              | The repo could not be cloned                                                                    |
| `switch_refused`            | Switching the branch could lose work, or is not possible now                                    |
| `git_failed`                | A pull or push ran and failed. `detail` is what it printed                                      |
| `open_failed`               | The repo was found but cannot be opened: it is not cloned, or cloning it failed                 |
| `invalid_config`            | The change would make the configuration invalid, or `config.toml` cannot be used                |

## Events

`events.subscribe` turns the connection into a stream. After the answer, the service sends one event per line and answers no further request on it.

```json
{ "id": 1, "result": { "seq": 41 } }
{ "event": "sync.started", "seq": 42, "time": 1766650000, "scope": "local" }
{ "event": "branch.changed", "seq": 43, "time": 1766650001, "path": "/code/api" }
{ "event": "sync.finished", "seq": 44, "time": 1766650001, "scope": "local", "ok": true }
```

| Key             | Type    | Meaning                                                           |
| --------------- | ------- | ----------------------------------------------------------------- |
| `event`         | string  | Name of the event. Ignore those that you do not know              |
| `seq`           | integer | Its number. See [order and gaps](#order-and-gaps)                 |
| `time`          | integer | When it was sent                                                  |
| `path`          | string  | Path of the repo in the catalog. Only for events about a repo     |
| `scope`         | string  | `full`, `local` or `remote`. Only for events about a sync         |
| `ok`            | boolean | Whether the sync ended without an error. Only for `sync.finished` |
| `merge_request` | object  | Which MR, and its status before and after. Only for `mr.changed`  |

Keys that do not belong to an event are left out. An event says **what to read again, not what is new**. It holds no error texts, no titles and no URLs.

`merge_request` is an object with `host`, `project` and `number`, and with the [status](sync.md#status) `before` and `after`. `before` is `null` when the MR was not in the list, and `after` is `null` when it is not in there any more: it was merged or closed, or does not concern you now. Both can be the same, when something else has changed.

```json
{ "event": "mr.changed", "seq": 45, "time": 1766650002, "merge_request": { "host": "git.example.com", "project": "acme/platform/api", "number": 12, "before": "waiting", "after": "ready" } }
```

| Event              | Meaning                                                                                                                                                 | Read again                                                                    |
| ------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| `repo.added`       | A repo came into the catalog. No other event about the repo comes with it                                                                               | Everything about the repo, `repos.list_uncloned`                              |
| `repo.removed`     | A repo left the catalog. No other event about the repo comes with it                                                                                    | `repos.list_uncloned`. Forget the repo                                        |
| `repo.changed`     | A key of the [repo](#repo) has another value. `git_refreshed_at` does not count                                                                         | `repos.list`                                                                  |
| `branch.changed`   | Branches came or went, point to another commit, or were hidden or shown. When it is the current branch that moved, `repo.changed` comes as well         | `branches.list`                                                               |
| `worktree.changed` | Worktrees came or went, or have another branch                                                                                                          | `branches.list` of all repos with its `git_common_dir`, for `checked_out`     |
| `catalog.changed`  | Anything may be different, for example after `db.reset`                                                                                                 | Everything                                                                    |
| `config.changed`   | A setting has another value, whoever changed it, or a file that could not be used is fixed                                                              | `config.get`, `roots.list`, `excludes.list`, `remotes.list`, `service.status` |
| `config.invalid`   | `config.toml` cannot be used, for a new reason. The values from before stay in use                                                                      | `service.status`                                                              |
| `sync.started`     | A sync has begun. `roots.add` is one, too, and so is the one that the service runs on its own                                                           | `service.status`                                                              |
| `sync.finished`    | It has ended. All events about what it changed came before. `ok` is also `true` when a host or a single repo had an error; `service.status` tells those | `service.status`, `repos.list_uncloned`                                       |
| `mr.changed`       | An open merge request of yours came or went, or something about it changed on its host                                                                  | `mrs.list`                                                                    |
| `events.lost`      | You did not keep up. All events up to this `seq` may be missing                                                                                         | Everything                                                                    |
| `events.heartbeat` | Nothing has happened for 30 seconds. Repeats the `seq` of the event before                                                                              | Nothing                                                                       |

- **Only real changes** give an event. A sync that finds everything as before sends `sync.started` and `sync.finished` and nothing else.
- **Without a request**, there are events as well. The service keeps [active projects](sync.md#in-the-background) current, so a commit in one of them gives `repo.changed` within seconds. It also runs a full sync now and then. That one makes way for a request that needs its turn: it then ends with `ok: false`, and starts again a minute later.
- **`mr.changed` comes for what a host has told**, not for a new time only. Which checkout belongs to an MR can also change without it, after a sync or when you switch a branch. So read `mrs.list` again after `repo.added`, `repo.removed`, `repo.changed`, `branch.changed` and `worktree.changed` too if you show checkouts.
- **Converting a repo** gives `repo.removed` for the old path and `repo.added` for the new one, in any order. When the path stays the same, it gives `repo.changed`. **Cloning** gives `repo.added`. **Removing** a repo, a watch root or a clone that is gone from the host gives `repo.removed` for each repo that leaves the catalog.
- **`config.changed` comes once for every change** of the configuration, through a request or by an edit of the file. An edit of comments gives none. After `config.invalid`, methods that change the configuration fail with `invalid_config` and leave the file alone, until `config.changed` says that it is fixed.
- **No event** comes for a repo of a remote source that is not cloned (read `repos.list_uncloned` when the table says so).
- A linked worktree can be a repo of the catalog itself. `worktree.changed` then comes with the path of only one of the two, so read `branches.list` again for every repo with the same `git_common_dir`.

### Order and gaps

- An event is sent **after the change is stored**. Whatever you read after an event has that change in it, or a later one. A change that was undone because something failed is not told.
- Changes are told in the order in which they were stored. Changes that were stored together, in one transaction, come in any order.
- When a request is answered, the events about what it changed already have their numbers. They can still arrive after the answer, because they come on another connection.
- `seq` counts up by 1 with every event, for all subscribers alike. A step of more than 1 means that events are missing, and `events.lost` takes the place of the missing ones. `events.heartbeat` does not count.
- The count starts again when the service starts. Do not compare numbers of two connections unless `service.hello` gives the same `pid` and `started_at`.

### How to miss nothing

1. Send `events.subscribe` and wait for the answer.
2. Then read the state, such as `repos.list`, **on another connection**.
3. Then handle the events, starting with the first one after the answer. Some tell a change that you have read already; reading it again does no harm.
4. After `events.lost`, `catalog.changed`, or a new connection, read everything again. Go on with the events that follow.
5. When you hear nothing for much longer than 30 seconds, the connection is dead: connect again.

A client that does not read never slows down the service or a sync. For each subscriber, up to 1 MiB of events waits in the service, which is thousands of them. Beyond that, the waiting events are dropped and `events.lost` is sent instead. A client that reads nothing at all for 30 seconds is disconnected.
