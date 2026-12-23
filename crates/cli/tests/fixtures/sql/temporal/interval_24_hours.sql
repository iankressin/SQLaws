-- check: schema_events.toml => Proven
-- check: schema_events.toml with session = { time_zone = "America/New_York" } => Proven
-- @law not_null(seen_at)
SELECT event_id, seen_at FROM events
WHERE seen_at + INTERVAL '24 hours' >= TIMESTAMPTZ '2026-11-01 20:00+00'
