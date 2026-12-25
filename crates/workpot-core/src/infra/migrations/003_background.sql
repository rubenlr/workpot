-- For the work that the service does in the background.

-- Tells a new commit apart from the state before it when nothing else about the repo changes.
ALTER TABLE locations ADD COLUMN head_commit TEXT;

-- Why the last sync could not clone the repo. NULL when it was not tried, or went well.
ALTER TABLE remote_repos ADD COLUMN clone_error TEXT;
