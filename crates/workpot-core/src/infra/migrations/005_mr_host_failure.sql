-- What kind of failure `last_error` is, for what depends on it: a host that limits the requests
-- must not be asked again before `next_attempt_at`, also after a restart. NULL after a success.
ALTER TABLE mr_hosts ADD COLUMN last_error_kind TEXT;
