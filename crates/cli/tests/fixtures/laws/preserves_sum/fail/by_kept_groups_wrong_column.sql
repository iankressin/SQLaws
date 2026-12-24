-- @law preserves_sum(orders.amount -> total, by = customer_id, kept_groups = true)
SELECT customer_id, SUM(order_id) AS total FROM orders GROUP BY customer_id ORDER BY total DESC, customer_id LIMIT 2
