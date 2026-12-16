-- check: schema_events.toml => Proven
-- check: schema_events.toml with session = { time_zone = "+05:30" } => Violated
--   counterexample 0: column(/output, seen_at) = [{"TimestampTz": "2026-10-31 18:30:00+00"}, {"TimestampTz": "2026-10-31 18:30:00+00"}]
-- check: schema_events.toml with session = { time_zone = "America/Sao_Paulo" } => Proven
-- check: schema_events_unknown_zone.toml => error: invalid time_zone "Mars/Olympus_Mons"
--   snapshot: session_unknown_time_zone_stderr
-- @law unique(event_day)
SELECT event_id, event_day, seen_at
FROM events
WHERE seen_at >= DATE '2026-11-01'
  AND seen_at < TIMESTAMPTZ '2026-11-01 00:00:00+00'
