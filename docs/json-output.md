# JSON output

`workpot list`, `workpot search`, `workpot mrs` and `workpot status` print JSON when you add `--json`. This page is the contract for scripts: what is written here stays as it is while `schema` is `1`.

## Rules

- **One object.** Stdout holds one JSON object and nothing else. Warnings and the log go to stderr.
- **`schema`** changes when a key goes away or gets another meaning. New keys and new values of a `string` that names a kind (such as `section`, `state` or a problem `code`) can come at any time without that, so ignore what you do not know.
- **Every key is always there.** A value that is not known, or that does not apply, is `null`.
- **Times** are integers: seconds since 1970-01-01 UTC. Their keys end in `_at`.
- **Passwords and tokens in URLs** are replaced with `***` in the `_url` keys and in error messages. Notes and descriptions are printed as somebody has written them.
- **Names, notes, descriptions, titles and branches** are what people or remote hosts have written. Treat them as untrusted text. JSON holds them unchanged, so remove control characters before you print them in a terminal.

In the tables, `repos[].path` is the key `path` of each object in the array `repos`. A type with `or null` can be `null`; the others never are. The keys of an object that is `null` are not there, of course.

## Errors and exit codes

When a command fails, stdout stays empty, stderr has the message as text, and the exit code is not 0. So check the exit code before you parse.

| Exit code | Meaning                                                                                      |
| --------- | -------------------------------------------------------------------------------------------- |
| 0         | Success. For `search`, also when nothing matches; for `status`, also when no service runs    |
| 1         | The command failed; stdout is empty                                                          |
| 2         | Wrong arguments; stdout is empty                                                             |
| 3         | Only `status`: there is a service, but it has not told its status. Stdout has the whole JSON |

## `workpot list --json` and `workpot search QUERY --json`

Both print the same object. `search` leaves out what does not match.

```bash
workpot list --json | jq -r '.repos[] | select(.is_dirty) | .path'
```

| Key                                  | Type                     | Meaning                                                                                                                                                                                                                                             |
| ------------------------------------ | ------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `schema`                             | integer                  | `1`                                                                                                                                                                                                                                                 |
| `repos`                              | array of objects         | Repos on this machine, in the order of the text output                                                                                                                                                                                              |
| `repos[].section`                    | string                   | Why the repo is where it is: `pinned`, `dirty`, `recent` or `rest`. `search` sorts only what matches, so a repo can be `rest` in `list` and `recent` in `search`                                                                                    |
| `repos[].path`                       | string                   | Absolute path of the checkout or the bare repo. Unique                                                                                                                                                                                              |
| `repos[].name`                       | string                   | Folder name                                                                                                                                                                                                                                         |
| `repos[].alias`                      | string or null           | Display name from `workpot alias`                                                                                                                                                                                                                   |
| `repos[].source`                     | string                   | How it got into the catalog: `scan` (found under a watch root) or `manual` (`workpot repo add`)                                                                                                                                                     |
| `repos[].branch`                     | string or null           | Current branch; the first 7 characters of the commit when no branch is checked out; `unborn` before the first commit                                                                                                                                |
| `repos[].is_dirty`                   | boolean or null          | Whether tracked files have uncommitted changes. Untracked files, files with merge conflicts and changes in submodules do not count, so `false` does not mean that the folder is safe to delete. `null` for a bare repo, and when git could not tell |
| `repos[].ahead`                      | integer or null          | Commits that the upstream does not have. `null` without an upstream                                                                                                                                                                                 |
| `repos[].behind`                     | integer or null          | Commits of the upstream that the branch does not have. `null` without an upstream                                                                                                                                                                   |
| `repos[].git_error`                  | string or null           | Why the last refresh could not read the git state. The values beside it can be older then                                                                                                                                                           |
| `repos[].git_refreshed_at`           | integer or null          | When a refresh last read `branch`, `is_dirty`, `ahead` and `behind`, or failed to. `null` before the first time                                                                                                                                     |
| `repos[].registered_at`              | integer                  | When the repo came into the catalog                                                                                                                                                                                                                 |
| `repos[].last_opened_at`             | integer or null          | When it was last opened with Workpot                                                                                                                                                                                                                |
| `repos[].tags`                       | array of strings         | Tags, without `#`                                                                                                                                                                                                                                   |
| `repos[].note`                       | string or null           | Text from `workpot note`                                                                                                                                                                                                                            |
| `repos[].merge_requests`             | array of objects or null | Your open MRs whose branch is checked out in this repo or one of its worktrees. `null` when the service is too old to know them                                                                                                                     |
| `repos[].merge_requests[].reference` | string                   | As in [`workpot mrs --json`](#workpot-mrs---json), like the next two                                                                                                                                                                                |
| `repos[].merge_requests[].status`    | string                   | Its status                                                                                                                                                                                                                                          |
| `repos[].merge_requests[].web_url`   | string                   | Its web page                                                                                                                                                                                                                                        |
| `repos[].merge_requests[].checkout`  | string                   | Path of the checkout or worktree                                                                                                                                                                                                                    |
| `uncloned`                           | array of objects         | Repos of the remote sources that are not cloned, in the order of the text output                                                                                                                                                                    |
| `uncloned[].remote`                  | string                   | Name of the remote source, as in `workpot remotes list`                                                                                                                                                                                             |
| `uncloned[].full_path`               | string                   | Path on the host, such as `acme/platform/api`. `workpot clone` takes `remote:full_path`                                                                                                                                                             |
| `uncloned[].name`                    | string                   | Last part of `full_path`                                                                                                                                                                                                                            |
| `uncloned[].clone_path`              | string                   | Where `workpot clone` would put it                                                                                                                                                                                                                  |
| `uncloned[].web_url`                 | string or null           | Its web page                                                                                                                                                                                                                                        |
| `uncloned[].ssh_url`                 | string or null           | URL to clone it with SSH                                                                                                                                                                                                                            |
| `uncloned[].https_url`               | string or null           | URL to clone it with HTTPS                                                                                                                                                                                                                          |
| `uncloned[].default_branch`          | string or null           | Default branch                                                                                                                                                                                                                                      |
| `uncloned[].is_archived`             | boolean                  | Whether it is archived on the host                                                                                                                                                                                                                  |
| `uncloned[].description`             | string or null           | Description on the host                                                                                                                                                                                                                             |
| `uncloned[].first_seen_at`           | integer                  | When a sync first found it                                                                                                                                                                                                                          |
| `uncloned[].last_seen_at`            | integer                  | When a sync last found it                                                                                                                                                                                                                           |

## `workpot mrs --json`

Your open merge requests (GitLab) and pull requests (GitHub), both called MR here, as the hosts have told them last. With `--refresh`, Workpot polls the hosts first. A host that gives no answer is no error: the exit code is 0, and `hosts` says what is wrong. [sync.md](sync.md#merge-requests) explains the statuses and which checkout belongs to an MR.

The order is the one of the text output. MRs from dependency bots come last. Within both groups, the order is `needs_you`, `failing`, `ready`, `waiting`, `draft`, and then the latest change first.

```bash
workpot mrs --json | jq -r '.merge_requests[] | select(.status == "needs_you") | .web_url'
```

| Key                                       | Type             | Meaning                                                                                 |
| ----------------------------------------- | ---------------- | --------------------------------------------------------------------------------------- |
| `schema`                                  | integer          | `1`                                                                                     |
| `hosts`                                   | array of objects | Every host of a remote in the catalog or of a remote source, also those without a login |
| `hosts[].host`                            | string           | Its name, in lower case                                                                 |
| `hosts[].provider`                        | string or null   | `github` or `gitlab`. `null` when there is no login and the name does not tell          |
| `hosts[].state`                           | string           | See [host states](#host-states)                                                         |
| `hosts[].last_success_at`                 | integer or null  | When it was last asked with success. Its MRs are from then                              |
| `hosts[].next_attempt_at`                 | integer or null  | When it is polled next. `null` when polling is off                                      |
| `hosts[].error`                           | string or null   | Why the last poll failed                                                                |
| `hosts[].incomplete`                      | string or null   | Why MRs can be missing although the last poll went well                                 |
| `merge_requests`                          | array of objects | Your open MRs                                                                           |
| `merge_requests[].status`                 | string           | `needs_you`, `failing`, `ready`, `waiting` or `draft`                                   |
| `merge_requests[].reference`              | string           | As people write it: `!12` on GitLab, `#12` on GitHub                                    |
| `merge_requests[].title`                  | string           | Its title                                                                               |
| `merge_requests[].web_url`                | string           | Its web page. Unique                                                                    |
| `merge_requests[].host`                   | string           | As in `hosts[].host`                                                                    |
| `merge_requests[].provider`               | string           | `github` or `gitlab`                                                                    |
| `merge_requests[].project`                | string           | The project that it merges into, such as `acme/platform/api`                            |
| `merge_requests[].number`                 | integer          | Its number in the project                                                               |
| `merge_requests[].source_branch`          | string           | The branch that it merges. Can be from a fork                                           |
| `merge_requests[].target_branch`          | string or null   | The branch that it merges into                                                          |
| `merge_requests[].author`                 | string or null   | User name of its author                                                                 |
| `merge_requests[].is_author`              | boolean          | Whether you wrote it                                                                    |
| `merge_requests[].is_assignee`            | boolean          | Whether you are assigned to it                                                          |
| `merge_requests[].is_reviewer`            | boolean          | Whether you are asked to review it                                                      |
| `merge_requests[].is_from_dependency_bot` | boolean          | Whether Renovate or Dependabot wrote it                                                 |
| `merge_requests[].checkouts`              | array of objects | Where its branch is checked out. Those at its last commit come first                    |
| `merge_requests[].checkouts[].path`       | string           | Path of the checkout or linked worktree                                                 |
| `merge_requests[].checkouts[].repo`       | string or null   | `repos[].path` in `workpot list --json` of the repo that it belongs to                  |
| `merge_requests[].updated_at`             | integer or null  | When it last changed on the host                                                        |
| `merge_requests[].fetched_at`             | integer          | When the host has told all this                                                         |

### Host states

| State          | Meaning                                                                                                                    |
| -------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `ok`           | The last poll went well                                                                                                    |
| `pending`      | It was not polled yet                                                                                                      |
| `no_login`     | Neither `glab` nor `gh` has a login for it, so Workpot does not contact it. Or the host does not accept the login any more |
| `cli_missing`  | The service has not found the `gh` or `glab` that would have the login                                                     |
| `unreachable`  | There is no connection, for example without the VPN                                                                        |
| `rate_limited` | The host wants fewer requests. `--refresh` leaves it alone until `next_attempt_at`                                         |
| `failed`       | Something else; see `error`                                                                                                |

## `workpot status --json`

`status` starts no service and looks at no repo: it reports what the service has stored last. It also answers while a sync runs, and gives up on a service that does not answer after 3 seconds.

```bash
workpot status --json | jq -r '.problems[].message'
```

| Key                                     | Type                     | Meaning                                                                                                                                 |
| --------------------------------------- | ------------------------ | --------------------------------------------------------------------------------------------------------------------------------------- |
| `schema`                                | integer                  | `1`                                                                                                                                     |
| `service`                               | object                   | The service, seen from this command                                                                                                     |
| `service.state`                         | string                   | See [service states](#service-states)                                                                                                   |
| `service.socket`                        | string                   | Path of the socket that the command has tried                                                                                           |
| `service.version`                       | string or null           | Version of the running service                                                                                                          |
| `service.protocol`                      | integer or null          | Version of the protocol that it speaks                                                                                                  |
| `service.pid`                           | integer or null          | Its process id                                                                                                                          |
| `service.started_at`                    | integer or null          | When it started                                                                                                                         |
| `service.uptime_seconds`                | integer or null          | For how long it has been running                                                                                                        |
| `sync`                                  | object or null           | Syncs. `null` when no service has told its status                                                                                       |
| `sync.running`                          | object or null           | The sync that runs now                                                                                                                  |
| `sync.running.scope`                    | string                   | `full`, `local` or `remote`                                                                                                             |
| `sync.running.started_at`               | integer                  | When it started                                                                                                                         |
| `sync.last_local`                       | object or null           | The last local sync that has ended, also as a part of a full one. `null` before the first                                               |
| `sync.last_local.status`                | string                   | `ok` or `error`                                                                                                                         |
| `sync.last_local.started_at`            | integer                  | When it started                                                                                                                         |
| `sync.last_local.finished_at`           | integer                  | When it ended                                                                                                                           |
| `sync.last_local.error`                 | string or null           | Why it failed                                                                                                                           |
| `sync.last_remote`                      | array of objects         | The last sync of each configured remote source, in the order of `config.toml`                                                           |
| `sync.last_remote[].remote`             | string                   | Name of the remote source                                                                                                               |
| `sync.last_remote[].status`             | string or null           | `ok` when the host has listed its repos, else `error`. A clone that failed after that is in `problems`. `null` before the first sync    |
| `sync.last_remote[].finished_at`        | integer or null          | When the listing ended. `null` before the first sync                                                                                    |
| `sync.last_remote[].error`              | string or null           | Why the listing failed                                                                                                                  |
| `catalog`                               | object or null           | Repos on this machine, as the last refresh has found them. `null` when no service has told its status                                   |
| `catalog.repos`                         | integer                  | How many there are                                                                                                                      |
| `catalog.dirty`                         | integer                  | Repos whose `is_dirty` is `true`, pinned ones included                                                                                  |
| `catalog.ahead`                         | integer                  | Repos with commits that the upstream does not have                                                                                      |
| `catalog.behind`                        | integer                  | Repos that lack commits of the upstream                                                                                                 |
| `catalog.git_errors`                    | array of objects         | Repos whose git state could not be read                                                                                                 |
| `catalog.git_errors[].path`             | string                   | Path of the repo                                                                                                                        |
| `catalog.git_errors[].name`             | string                   | Folder name                                                                                                                             |
| `catalog.git_errors[].message`          | string                   | What went wrong                                                                                                                         |
| `merge_request_hosts`                   | array of objects or null | Hosts that can have MRs of yours, as `hosts` in [`workpot mrs --json`](#workpot-mrs---json). `null` when no service has told its status |
| `merge_request_hosts[].host`            | string                   | Its name, in lower case                                                                                                                 |
| `merge_request_hosts[].provider`        | string or null           | `github` or `gitlab`. `null` when there is no login and the name does not tell                                                          |
| `merge_request_hosts[].state`           | string                   | See [host states](#host-states)                                                                                                         |
| `merge_request_hosts[].last_success_at` | integer or null          | When it was last asked with success. Its MRs are from then                                                                              |
| `merge_request_hosts[].next_attempt_at` | integer or null          | When it is polled next. `null` when polling is off                                                                                      |
| `merge_request_hosts[].error`           | string or null           | Why the last poll failed                                                                                                                |
| `merge_request_hosts[].incomplete`      | string or null           | Why MRs can be missing although the last poll went well                                                                                 |
| `notifications`                         | object or null           | Notifications on your desktop. `null` when no service has told its status, or it is too old to know them                                |
| `notifications.state`                   | string                   | See [notification states](#notification-states)                                                                                         |
| `notifications.error`                   | string or null           | Why the last one was not shown                                                                                                          |
| `problems`                              | array of objects         | What you should know about. Empty when the service knows of nothing                                                                     |
| `problems[].code`                       | string                   | Stable name of the kind of problem; see [problem codes](#problem-codes)                                                                 |
| `problems[].message`                    | string                   | The problem and, where there is one, the way out, for people. The wording can change                                                    |

### Service states

| State           | Exit code | Meaning                                                                                                                                                                                       |
| --------------- | --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `running`       | 0 or 3    | It answers. 3 when it has not told its status; then `sync` and `catalog` are `null` and `problems` says why                                                                                   |
| `not_running`   | 0         | No service runs. The next command that needs one starts it                                                                                                                                    |
| `not_listening` | 3         | A service has the catalog but does not listen on the socket: it is starting or stopping, or was started with another `WORKPOT_SOCKET`. One that has been suspended for long can show this too |
| `unresponsive`  | 3         | It gives no proper answer in time, for example because it is suspended                                                                                                                        |
| `unreachable`   | 3         | The command cannot connect, for example because the socket belongs to another user                                                                                                            |

### Notification states

| State     | Meaning                                                                                                                   |
| --------- | ------------------------------------------------------------------------------------------------------------------------- |
| `ok`      | The system has taken the last one. It does not tell whether you saw it: that depends on its settings                      |
| `pending` | There was none since the service has started                                                                              |
| `off`     | `notifications.enabled` is `false`                                                                                        |
| `failed`  | The last one could not be shown; see `error`. On a machine without a desktop, that is normal and nothing else is affected |

A notification that could not be shown is not in `problems` and does not change the exit code.

### Problem codes

| Code                      | Meaning                                                                                                                                                     |
| ------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `local_sync_failed`       | The last local sync failed                                                                                                                                  |
| `remote_sync_failed`      | The last sync of a remote source failed. One problem for each source                                                                                        |
| `clone_failed`            | The last sync could not clone a repo that `clone_policy = "auto"` asks for. One problem for each source, with the reason of the first repo                  |
| `projects_not_watched`    | The system does not let the service watch all active projects, or fails to. Their changes show up later, as they are only looked at regularly               |
| `config_invalid`          | `config.toml` is missing, empty or invalid. The values from before stay in use                                                                              |
| `service_version_differs` | The service runs another version than the command, mostly after an upgrade. When the versions do not understand each other, `sync` and `catalog` are `null` |
| `service_outdated`        | The service is too old to tell its status                                                                                                                   |
| `service_incompatible`    | The service speaks another protocol than the command                                                                                                        |
| `service_not_listening`   | State `not_listening`                                                                                                                                       |
| `service_unresponsive`    | State `unresponsive`                                                                                                                                        |
| `service_unreachable`     | State `unreachable`                                                                                                                                         |
| `status_failed`           | The service answers but could not tell its status, for example because it cannot read the catalog                                                           |

A repo with a git error is in `catalog.git_errors` and is not a problem of its own.
