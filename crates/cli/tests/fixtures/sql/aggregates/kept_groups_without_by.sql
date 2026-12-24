-- @law preserves_sum(orders.quantity -> total, kept_groups = true)
SELECT customer_id, SUM(quantity) AS total
FROM orders
GROUP BY customer_id
ORDER BY total DESC, customer_id
LIMIT 2
