-- check: schema_events.toml => Violated, Proven
--   snapshot: temporal_events_week_text
--   counterexample 0: column(/output, event_day) = [{"Date": "2026-11-01"}, {"Date": "2026-11-01"}]
--   counterexample 0: column(/output, logged_at) = [{"Timestamp": "2026-11-01 08:00:00"}, {"Timestamp": "2026-11-01 08:00:00"}]
--   counterexample 0: column(/output, seen_at) = [{"TimestampTz": "2026-11-01 00:00:00+00"}, {"TimestampTz": "2026-11-01 00:00:00+00"}]
-- @law unique(event_day)
-- @law not_null(seen_at)
SELECT event_id, event_day, logged_at, seen_at FROM events
WHERE event_day BETWEEN DATE '2026-11-01' AND '2026-11-07'
  AND logged_at >= CAST('2026-11-01 08:00' AS timestamp)
  AND logged_at < '2026-11-02'::timestamp
  AND '[2026-11-01,2026-11-08)'::tstzrange @> seen_at
