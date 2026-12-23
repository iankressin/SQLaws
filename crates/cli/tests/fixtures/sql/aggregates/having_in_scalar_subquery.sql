-- check: having.toml => Proven
-- @law same_as("having_in_scalar_subquery_cte.sql")
SELECT order_id, (SELECT SUM(quantity) FROM orders HAVING COUNT(*) > 1) AS units FROM orders
