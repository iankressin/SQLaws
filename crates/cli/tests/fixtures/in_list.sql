-- check: schema_join_using.toml => Violated, Proven, Proven
--   counterexample 0: len(/inputs/public.shipments/rows) = 2
--   counterexample 0: len(/output/rows) = 2
--   counterexample 0: /output/rows/0 = /output/rows/1
-- @law unique(tracking_code)
-- @law not_null(tracking_code)
-- @law preserves_count(shipments, filtered = true)
SELECT tracking_code FROM shipments WHERE tracking_code IN (5, 5, NULL)
