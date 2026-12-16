-- check: schema_join_using.toml => Violated
-- @law not_null(tracking_code)
SELECT s.tracking_code FROM shipments s
WHERE NOT (s.tracking_code IN (SELECT tracking_code FROM carriers))
