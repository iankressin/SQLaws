-- check: schema_events.toml => Proven
-- @law returns(columns = 2)
SELECT event_id, logged_at FROM events
WHERE logged_at >= TIMESTAMP '2026-11-08 10:05' AND logged_at < TIMESTAMP '2026-11-08 10:20'
