-- check: nullable_orders.toml --bound 2 => Proven, Violated
-- @law same_as("filtered_correlated_scalar.pgsql")
-- @law same_as("filtered_correlated_scalar_any.pgsql")
SELECT c.customer_id,
  (SELECT COUNT(*) FILTER (WHERE o.quantity > 1) FROM orders o WHERE o.customer_id = c.customer_id) AS large,
  (SELECT SUM(o.quantity * 2) FROM orders o WHERE o.customer_id = c.customer_id) AS doubled
FROM customers c
