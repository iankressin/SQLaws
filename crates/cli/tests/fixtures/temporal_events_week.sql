-- check: schema_events.toml => Violated, Proven
--   snapshot: temporal_events_week_text
-- @law unique(event_day)
-- @law not_null(seen_at)
SELECT event_id, event_day, logged_at, seen_at FROM events
WHERE event_day BETWEEN DATE '2026-11-01' AND '2026-11-07'
  AND logged_at >= CAST('2026-11-01 08:00' AS timestamp)
  AND logged_at < '2026-11-02'::timestamp
  AND '[2026-11-01,2026-11-08)'::tstzrange @> seen_at
