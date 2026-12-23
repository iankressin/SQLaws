-- check: schema_events.toml => Proven, Proven
-- check: schema_events.toml with session = { time_zone = "America/New_York" } => Violated, Proven
-- @law same_as("interval_24_hours.sql")
-- @law not_null(seen_at)
-- New York clocks go back on 2026-11-01, so that day has 25 hours.
SELECT event_id, seen_at FROM events
WHERE seen_at + INTERVAL '1 day' >= TIMESTAMPTZ '2026-11-01 20:00+00'
