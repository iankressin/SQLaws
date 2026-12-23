-- check: nullable_orders.toml => Proven
-- @law same_as("filtered_global_where.sql")
SELECT SUM(quantity) FILTER (WHERE quantity > 1) AS total, COUNT(*) FILTER (WHERE quantity > 1) AS n,
  COUNT(returned) FILTER (WHERE quantity > 1) AS returns,
  AVG(unit_price) FILTER (WHERE quantity > 1) AS mean,
  MAX(quantity - returned) FILTER (WHERE quantity > 1) AS kept
FROM orders
