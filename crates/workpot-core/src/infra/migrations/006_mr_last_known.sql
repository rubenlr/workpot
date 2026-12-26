-- What was known last about the facts that a user is told about. The columns for these facts become
-- NULL when an answer does not have them. Without a memory of what was there before, the same fact
-- would be news again with the next answer.
ALTER TABLE merge_requests ADD COLUMN last_approved INTEGER;
ALTER TABLE merge_requests ADD COLUMN last_pipeline_failed INTEGER;
-- For which commit. NULL also when the host did not tell which.
ALTER TABLE merge_requests ADD COLUMN last_failed_commit TEXT;
ALTER TABLE merge_requests ADD COLUMN last_review_missing INTEGER NOT NULL DEFAULT 0;

UPDATE merge_requests SET
  last_approved = CASE
    WHEN approved = 0 THEN 0
    WHEN approved = 1 AND approved_by IS NOT NULL THEN approved_by <> '[]'
  END,
  last_pipeline_failed = pipeline = 'failed',
  last_failed_commit = CASE WHEN pipeline = 'failed' THEN head_commit END,
  last_review_missing = coalesce(own_review IN ('unreviewed', 'started', 'unapproved'), 0)
WHERE approved IS NOT NULL OR pipeline IS NOT NULL OR own_review IS NOT NULL;
