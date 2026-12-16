-- check: schema_join_using.toml => Proven, Violated
-- @law not_null(tracking_code)
-- @law unique(tracking_code)
SELECT s.tracking_code FROM shipments s
WHERE s.tracking_code IN (SELECT DISTINCT tracking_code FROM carriers)
