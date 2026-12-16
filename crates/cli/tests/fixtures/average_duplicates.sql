-- check: schema.toml => Violated, Proven
--   counterexample 0: len(/inputs/public.orders/rows) = 3
--   counterexample 0: /output/rows/0/cells/1/Numeric = "0.33333333333333333333"
-- @law not_null(marker)
-- @law not_null(mean_value)
WITH means AS (
  SELECT AVG(amount) AS mean_value, COUNT(*) AS n, SUM(amount) AS total
  FROM orders WHERE amount IN (0, 1)
)
SELECT NULL AS marker, mean_value FROM means
WHERE n = 3 AND total = 1 AND mean_value + mean_value + mean_value <> total
