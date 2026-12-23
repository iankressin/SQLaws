-- check: schema_events.toml => Proven, Violated
-- @law same_as("date_bin_quarter_hour_ref.sql")
-- @law unique(logged_at)
SELECT event_id, logged_at FROM events
WHERE date_bin('15 minutes', logged_at, TIMESTAMP '2026-01-01 00:05') = TIMESTAMP '2026-11-08 10:05'
  AND date_bin('15 minutes', logged_at, TIMESTAMP '2030-01-01 00:05') = TIMESTAMP '2026-11-08 10:05'
