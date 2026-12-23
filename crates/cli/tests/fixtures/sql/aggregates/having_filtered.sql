-- check: having.toml => Proven
-- @law preserves_sum(orders.quantity -> units, by = customer_id, filtered = true)
SELECT customer_id, SUM(quantity) AS units FROM orders
WHERE quantity > 0 GROUP BY customer_id HAVING COUNT(*) > 0
