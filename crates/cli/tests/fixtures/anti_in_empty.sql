-- check: schema_join_using.toml => Violated
--   counterexample 0: len(/inputs/public.carriers/rows) = 0
-- @law not_null(tracking_code)
SELECT s.tracking_code FROM shipments s
WHERE NOT (s.tracking_code IN (SELECT tracking_code FROM carriers))
