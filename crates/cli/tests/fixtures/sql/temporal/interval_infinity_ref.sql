-- check: schema_events.toml => Proven
-- @law returns(columns = 2)
SELECT event_id, seen_at FROM events WHERE seen_at = 'infinity'
