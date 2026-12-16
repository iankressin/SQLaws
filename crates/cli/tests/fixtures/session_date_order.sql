-- check: schema_events.toml => Proven
-- check: schema_events_dmy.toml => Violated
-- check: schema_events_sao_paulo.toml => Proven
-- @law unique(event_day)
SELECT event_id, event_day
FROM events
WHERE event_day BETWEEN '03/02/2026' AND '02/03/2026'
