-- check: schema_case.toml => Violated, Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 0
--   counterexample 0: column(/output, total) = [{"Int": 0}]
--   counterexample 1: len(/output/rows) = 1
-- @law on_empty(no_rows)
-- @law not_null(largest)
SELECT CASE WHEN COUNT(*) = 0 THEN 0 ELSE SUM(quantity) END AS total,
  CASE WHEN COUNT(*) > 0 THEN MAX(quantity) END AS largest
FROM orders
