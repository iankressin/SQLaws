-- check: schema_events.toml => Violated
--   counterexample 0: column(/output, day) = ["Null"]
-- @law not_null(day)
SELECT date_trunc('day', seen_at) AS day FROM events
