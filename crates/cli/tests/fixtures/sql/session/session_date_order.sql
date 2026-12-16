-- check: schema_events.toml => Proven
-- check: schema_events.toml with session = { date_order = "DMY" } => Violated
--   counterexample 0: column(/output, event_day) = [{"Date": "2026-02-03"}, {"Date": "2026-02-03"}]
-- check: schema_events.toml with session = { time_zone = "America/Sao_Paulo" } => Proven
-- @law unique(event_day)
SELECT event_id, event_day FROM events
WHERE event_day BETWEEN '03/02/2026' AND '02/03/2026'
