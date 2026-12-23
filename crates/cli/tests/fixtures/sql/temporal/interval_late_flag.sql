-- check: schema_events.toml => Proven, Violated
--   counterexample 1: column(/output, late) = ["Null"]
-- @law unique(event_id)
-- @law not_null(late)
SELECT event_id, seen_at + INTERVAL '1 hour' > TIMESTAMPTZ '2026-11-08 00:00+00' AS late
FROM events
