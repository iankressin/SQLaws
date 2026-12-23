-- check: schema_events.toml => Proven
-- @law same_as("interval_infinity_ref.sql")
SELECT event_id, seen_at FROM events
WHERE seen_at - INTERVAL '1 day' = TIMESTAMPTZ 'infinity' - INTERVAL '1 year'
