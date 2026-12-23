-- check: nullable_orders.toml => Violated
--   counterexample 0: column(/output, large) = [{"Int": 0}]
--   counterexample 0: column(/output, total) = ["Null"]
--   counterexample 0: column(/output, low) = ["Null"]
--   counterexample 0: column(/output, high) = ["Null"]
--   counterexample 0: column(/output, mean) = ["Null"]
--   counterexample 0: column(/output, n) = [{"Int": 2}]
--   counterexample 0: column(/output, every) != ["Null"]
-- @law not_null(marker)
WITH totals AS (
  SELECT customer_id, COUNT(*) FILTER (WHERE quantity > 1) AS large,
    SUM(quantity) FILTER (WHERE quantity > 1) AS total, MIN(quantity) FILTER (WHERE quantity > 1) AS low,
    MAX(quantity) FILTER (WHERE quantity > 1) AS high, AVG(quantity) FILTER (WHERE quantity > 1) AS mean,
    COUNT(*) AS n, COUNT(quantity) AS known, SUM(quantity) AS every
  FROM orders GROUP BY customer_id
)
SELECT NULL AS marker, large, total, low, high, mean, n, every FROM totals
WHERE customer_id IS NULL AND n = 2 AND known = 1 AND large = 0
