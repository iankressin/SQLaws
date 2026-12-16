-- check: schema_events.toml with session = { time_zone = "America/New_York" } => Violated
--   counterexample 0: column(/output, logged_at) = [{"Timestamp": "2026-03-08 02:00:00"}, {"Timestamp": "2026-03-08 02:00:00"}]
-- @law unique(event_day)
-- PostgreSQL reads a New York wall clock in the 02:00-03:00 DST gap at the standard offset, so
-- 02:00 local, like 03:00 local, is 07:00 UTC.
SELECT event_id, event_day, logged_at FROM events
WHERE logged_at >= TIMESTAMPTZ '2026-03-08 07:00:00+00'
  AND logged_at < TIMESTAMPTZ '2026-03-08 07:30:00+00'
