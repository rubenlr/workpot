# JSON output

`workpot list`, `workpot search` and `workpot status` print JSON when you add `--json`. This page is the contract for scripts: what is written here stays as it is while `schema` is `1`.

## Rules

- **One object.** Stdout holds one JSON object and nothing else. Warnings and the log go to stderr.
- **`schema`** changes when a key goes away or gets another meaning. New keys and new values of a `string` that names a kind (such as `section`, `state` or a problem `code`) can come at any time without that, so ignore what you do not know.
- **Every key is always there.** A value that is not known, or that does not apply, is `null`.
- **Times** are integers: seconds since 1970-01-01 UTC. Their keys end in `_at`.
- **Passwords and tokens in URLs** are replaced with `***` in the `_url` keys and in error messages. Notes and descriptions are printed as somebody has written them.
- **Names, notes and descriptions** are what people or remote hosts have written. Treat them as untrusted text.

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

| Key                         | Type             | Meaning                                                                                                                                                                                                                                             |
| --------------------------- | ---------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `schema`                    | integer          | `1`                                                                                                                                                                                                                                                 |
| `repos`                     | array of objects | Repos on this machine, in the order of the text output                                                                                                                                                                                              |
| `repos[].section`           | string           | Why the repo is where it is: `pinned`, `dirty`, `recent` or `rest`. `search` sorts only what matches, so a repo can be `rest` in `list` and `recent` in `search`                                                                                    |
| `repos[].path`              | string           | Absolute path of the checkout or the bare repo. Unique                                                                                                                                                                                              |
| `repos[].name`              | string           | Folder name                                                                                                                                                                                                                                         |
| `repos[].alias`             | string or null   | Display name from `workpot alias`                                                                                                                                                                                                                   |
| `repos[].source`            | string           | How it got into the catalog: `scan` (found under a watch root) or `manual` (`workpot repo add`)                                                                                                                                                     |
| `repos[].branch`            | string or null   | Current branch; the first 7 characters of the commit when no branch is checked out; `unborn` before the first commit                                                                                                                                |
| `repos[].is_dirty`          | boolean or null  | Whether tracked files have uncommitted changes. Untracked files, files with merge conflicts and changes in submodules do not count, so `false` does not mean that the folder is safe to delete. `null` for a bare repo, and when git could not tell |
| `repos[].ahead`             | integer or null  | Commits that the upstream does not have. `null` without an upstream                                                                                                                                                                                 |
| `repos[].behind`            | integer or null  | Commits of the upstream that the branch does not have. `null` without an upstream                                                                                                                                                                   |
| `repos[].git_error`         | string or null   | Why the last refresh could not read the git state. The values beside it can be older then                                                                                                                                                           |
| `repos[].git_refreshed_at`  | integer or null  | When a refresh last read `branch`, `is_dirty`, `ahead` and `behind`, or failed to. `null` before the first time                                                                                                                                     |
| `repos[].registered_at`     | integer          | When the repo came into the catalog                                                                                                                                                                                                                 |
| `repos[].last_opened_at`    | integer or null  | When it was last opened with Workpot                                                                                                                                                                                                                |
| `repos[].tags`              | array of strings | Tags, without `#`                                                                                                                                                                                                                                   |
| `repos[].note`              | string or null   | Text from `workpot note`                                                                                                                                                                                                                            |
| `uncloned`                  | array of objects | Repos of the remote sources that are not cloned, in the order of the text output                                                                                                                                                                    |
| `uncloned[].remote`         | string           | Name of the remote source, as in `workpot remotes list`                                                                                                                                                                                             |
| `uncloned[].full_path`      | string           | Path on the host, such as `acme/platform/api`. `workpot clone` takes `remote:full_path`                                                                                                                                                             |
| `uncloned[].name`           | string           | Last part of `full_path`                                                                                                                                                                                                                            |
| `uncloned[].clone_path`     | string           | Where `workpot clone` would put it                                                                                                                                                                                                                  |
| `uncloned[].web_url`        | string or null   | Its web page                                                                                                                                                                                                                                        |
| `uncloned[].ssh_url`        | string or null   | URL to clone it with SSH                                                                                                                                                                                                                            |
| `uncloned[].https_url`      | string or null   | URL to clone it with HTTPS                                                                                                                                                                                                                          |
| `uncloned[].default_branch` | string or null   | Default branch                                                                                                                                                                                                                                      |
| `uncloned[].is_archived`    | boolean          | Whether it is archived on the host                                                                                                                                                                                                                  |
| `uncloned[].description`    | string or null   | Description on the host                                                                                                                                                                                                                             |
| `uncloned[].first_seen_at`  | integer          | When a sync first found it                                                                                                                                                                                                                          |
| `uncloned[].last_seen_at`   | integer          | When a sync last found it                                                                                                                                                                                                                           |

## `workpot status --json`

`status` starts no service and looks at no repo: it reports what the service has stored last. It also answers while a sync runs, and gives up on a service that does not answer after 3 seconds.

```bash
workpot status --json | jq -r '.problems[].message'
```

| Key                              | Type             | Meaning                                                                                                                              |
| -------------------------------- | ---------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| `schema`                         | integer          | `1`                                                                                                                                  |
| `service`                        | object           | The service, seen from this command                                                                                                  |
| `service.state`                  | string           | See [service states](#service-states)                                                                                                |
| `service.socket`                 | string           | Path of the socket that the command has tried                                                                                        |
| `service.version`                | string or null   | Version of the running service                                                                                                       |
| `service.protocol`               | integer or null  | Version of the protocol that it speaks                                                                                               |
| `service.pid`                    | integer or null  | Its process id                                                                                                                       |
| `service.started_at`             | integer or null  | When it started                                                                                                                      |
| `service.uptime_seconds`         | integer or null  | For how long it has been running                                                                                                     |
| `sync`                           | object or null   | Syncs. `null` when no service has told its status                                                                                    |
| `sync.running`                   | object or null   | The sync that runs now                                                                                                               |
| `sync.running.scope`             | string           | `full`, `local` or `remote`                                                                                                          |
| `sync.running.started_at`        | integer          | When it started                                                                                                                      |
| `sync.last_local`                | object or null   | The last local sync that has ended, also as a part of a full one. `null` before the first                                            |
| `sync.last_local.status`         | string           | `ok` or `error`                                                                                                                      |
| `sync.last_local.started_at`     | integer          | When it started                                                                                                                      |
| `sync.last_local.finished_at`    | integer          | When it ended                                                                                                                        |
| `sync.last_local.error`          | string or null   | Why it failed                                                                                                                        |
| `sync.last_remote`               | array of objects | The last sync of each configured remote source, in the order of `config.toml`                                                        |
| `sync.last_remote[].remote`      | string           | Name of the remote source                                                                                                            |
| `sync.last_remote[].status`      | string or null   | `ok` when the host has listed its repos, else `error`. A clone that failed after that is in `problems`. `null` before the first sync |
| `sync.last_remote[].finished_at` | integer or null  | When the listing ended. `null` before the first sync                                                                                 |
| `sync.last_remote[].error`       | string or null   | Why the listing failed                                                                                                               |
| `catalog`                        | object or null   | Repos on this machine, as the last refresh has found them. `null` when no service has told its status                                |
| `catalog.repos`                  | integer          | How many there are                                                                                                                   |
| `catalog.dirty`                  | integer          | Repos whose `is_dirty` is `true`, pinned ones included                                                                               |
| `catalog.ahead`                  | integer          | Repos with commits that the upstream does not have                                                                                   |
| `catalog.behind`                 | integer          | Repos that lack commits of the upstream                                                                                              |
| `catalog.git_errors`             | array of objects | Repos whose git state could not be read                                                                                              |
| `catalog.git_errors[].path`      | string           | Path of the repo                                                                                                                     |
| `catalog.git_errors[].name`      | string           | Folder name                                                                                                                          |
| `catalog.git_errors[].message`   | string           | What went wrong                                                                                                                      |
| `problems`                       | array of objects | What you should know about. Empty when the service knows of nothing                                                                  |
| `problems[].code`                | string           | Stable name of the kind of problem; see [problem codes](#problem-codes)                                                              |
| `problems[].message`             | string           | The problem and, where there is one, the way out, for people. The wording can change                                                 |

### Service states

| State           | Exit code | Meaning                                                                                                                                                                                       |
| --------------- | --------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `running`       | 0 or 3    | It answers. 3 when it has not told its status; then `sync` and `catalog` are `null` and `problems` says why                                                                                   |
| `not_running`   | 0         | No service runs. The next command that needs one starts it                                                                                                                                    |
| `not_listening` | 3         | A service has the catalog but does not listen on the socket: it is starting or stopping, or was started with another `WORKPOT_SOCKET`. One that has been suspended for long can show this too |
| `unresponsive`  | 3         | It gives no proper answer in time, for example because it is suspended                                                                                                                        |
| `unreachable`   | 3         | The command cannot connect, for example because the socket belongs to another user                                                                                                            |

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
