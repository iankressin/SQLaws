-- check: schema_join_using.toml => Violated, Proven, Proven
-- @law unique(tracking_code)
-- @law not_null(tracking_code)
-- @law preserves_count(shipments, filtered = true)
SELECT tracking_code FROM shipments WHERE tracking_code IN (5, 5, NULL)
