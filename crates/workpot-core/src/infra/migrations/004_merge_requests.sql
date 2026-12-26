-- Merge requests of the user (GitLab) and pull requests (GitHub). They belong to projects on a
-- host and not to folders, so nothing here refers to `locations` or `projects`.
--
-- NULL means that the host did not say. Columns with a state hold any text: a value that this
-- version does not know is kept, and one that a newer version has written can be read.

CREATE TABLE merge_requests (
  host TEXT NOT NULL,
  project_path TEXT NOT NULL,
  number INTEGER NOT NULL,
  provider TEXT NOT NULL,
  project_url TEXT,
  title TEXT NOT NULL,
  web_url TEXT NOT NULL,
  state TEXT NOT NULL,
  draft INTEGER,
  source_branch TEXT NOT NULL,
  target_branch TEXT,
  source_project_path TEXT,
  source_project_url TEXT,
  head_commit TEXT,
  author TEXT,
  author_is_bot INTEGER,
  -- Roles and review of the user in `mr_hosts.user_name`.
  is_author INTEGER NOT NULL,
  is_assignee INTEGER NOT NULL,
  is_reviewer INTEGER NOT NULL,
  own_review TEXT,
  approved INTEGER,
  approvals_required INTEGER,
  approvals_left INTEGER,
  -- JSON array of user names.
  approved_by TEXT,
  changes_requested INTEGER,
  pipeline TEXT,
  merge_status TEXT,
  conflicts INTEGER,
  open_discussions INTEGER,
  updated_at INTEGER,
  merged_at INTEGER,
  closed_at INTEGER,
  -- When the host gave these facts.
  fetched_at INTEGER NOT NULL,
  -- Still open for all we know, but no longer a concern of the user, or hidden from them.
  dropped INTEGER NOT NULL DEFAULT 0,
  -- When Workpot saw that it was merged, closed or dropped. Old ones are deleted.
  ended_at INTEGER,
  -- When its final state was asked for last, since it is missing in the lists of the host.
  asked_at INTEGER,
  PRIMARY KEY (host, project_path, number)
);

CREATE TABLE mr_hosts (
  host TEXT NOT NULL PRIMARY KEY,
  provider TEXT NOT NULL,
  -- The login that the stored merge requests are for.
  user_name TEXT,
  last_success_at INTEGER,
  -- Why the last answer was not complete.
  incomplete TEXT,
  -- Whether this login has ever got a complete answer.
  was_complete INTEGER NOT NULL DEFAULT 0,
  -- Of the last attempt. NULL after a success.
  last_error TEXT,
  last_error_at INTEGER,
  next_attempt_at INTEGER
);

-- Finds the checkouts of a merge request by its branch.
CREATE INDEX idx_branches_name ON branches(name);
