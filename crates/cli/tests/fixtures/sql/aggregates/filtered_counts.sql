-- check: nullable_orders.toml --bound 2 => Proven, Proven
-- @law same_as("filtered_counts_joined.sql")
-- @law not_null(large)
SELECT customer_id, COUNT(*) FILTER (WHERE quantity > 1) AS large,
  COUNT(*) FILTER (WHERE NOT quantity > 1) AS small, COUNT(*) AS n
FROM orders GROUP BY customer_id
