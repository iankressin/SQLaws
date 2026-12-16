-- check: schema_events_new_york.toml => Violated
-- @law unique(event_day)
SELECT event_id, event_day, logged_at
FROM events
WHERE logged_at >= TIMESTAMPTZ '2026-03-08 07:00:00+00'
  AND logged_at < TIMESTAMPTZ '2026-03-08 07:30:00+00'
