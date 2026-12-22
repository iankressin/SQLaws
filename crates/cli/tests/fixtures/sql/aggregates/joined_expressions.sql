-- check: nullable_orders.toml --bound 2 => Proven
-- @law same_as("joined_expressions_cte.sql")
SELECT c.customer_id, SUM(o.quantity - c.quantity) AS extra, SUM(o.quantity) AS ordered,
  MAX(c.quantity) FILTER (WHERE o.quantity > c.quantity) AS exceeded
FROM customers c LEFT JOIN orders o ON o.customer_id = c.customer_id
GROUP BY c.customer_id
