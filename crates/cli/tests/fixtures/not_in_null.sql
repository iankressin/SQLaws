-- check: schema_join_using.toml => Proven, Violated
--   counterexample 1: /output/rows = []
-- @law not_null(marker)
-- @law preserves_count(shipments)
SELECT NULL AS marker FROM shipments WHERE tracking_code NOT IN (5, NULL)
