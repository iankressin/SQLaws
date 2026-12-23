-- check: schema_events.toml => Proven, Violated
-- @law same_as("interval_month_end_ref.sql")
-- @law unique(event_day)
SELECT event_id, event_day FROM events
WHERE event_day + INTERVAL '1 month' = DATE '2026-01-31' + INTERVAL '1 month'
