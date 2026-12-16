-- check: schema_join_using.toml => Violated, Violated
-- @law not_null(marker)
-- @law not_null(tracking_code)
SELECT s.tracking_code, NULL AS marker FROM shipments s
WHERE NOT EXISTS (SELECT 1 FROM carriers c WHERE c.tracking_code = s.tracking_code)
  AND EXISTS (SELECT 1 FROM carriers WHERE tracking_code IS NULL)
