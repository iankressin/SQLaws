-- check: schema_events.toml => Proven, Violated
-- @law unique(event_id)
-- @law not_null(minute)
SELECT event_id, EXTRACT(minute FROM logged_at) AS minute FROM events
