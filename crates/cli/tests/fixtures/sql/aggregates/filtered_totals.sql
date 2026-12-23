-- check: nullable_orders.toml --bound 2 => Proven, Proven, Violated
--   counterexample 2: column(/output, total) = ["Null"]
--   counterexample 2: column(/output, kinds) = [{"Int": 0}]
-- @law same_as("filtered_totals_joined.sql")
-- @law not_null(kinds)
-- @law not_null(total)
SELECT customer_id, SUM(quantity) FILTER (WHERE quantity > 1) AS total,
  MIN(quantity) FILTER (WHERE quantity > 1) AS low, MAX(quantity) FILTER (WHERE quantity > 1) AS high,
  COUNT(DISTINCT quantity) FILTER (WHERE quantity > 1) AS kinds,
  SUM(returned) FILTER (WHERE NOT quantity > 1) AS returned, SUM(quantity) AS every
FROM orders GROUP BY customer_id
