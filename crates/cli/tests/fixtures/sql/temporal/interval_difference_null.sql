-- check: schema_events.toml => Proven, Violated
--   counterexample 1: column(/output, soon) = ["Null"]
-- @law unique(event_id)
-- @law not_null(soon)
SELECT event_id, seen_at - TIMESTAMPTZ '2026-11-08 00:00+00' < INTERVAL '1 day' AS soon FROM events
