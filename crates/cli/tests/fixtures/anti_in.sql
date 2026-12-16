-- check: schema_join_using.toml => Proven
-- @law not_null(marker)
SELECT NULL AS marker FROM shipments s
WHERE s.tracking_code NOT IN (SELECT tracking_code FROM carriers)
  AND EXISTS (SELECT 1 FROM carriers WHERE tracking_code IS NULL)
