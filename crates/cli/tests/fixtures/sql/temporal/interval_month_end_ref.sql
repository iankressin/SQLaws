-- check: schema_events.toml => Proven
-- @law returns(columns = 2)
SELECT event_id, event_day FROM events
WHERE event_day BETWEEN DATE '2026-01-28' AND DATE '2026-01-31'
