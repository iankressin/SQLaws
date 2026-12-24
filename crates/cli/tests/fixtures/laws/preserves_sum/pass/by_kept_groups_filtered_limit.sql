-- @law preserves_sum(orders.amount -> total, by = customer_id, filtered = true, kept_groups = true)
SELECT customer_id, SUM(amount) AS total FROM orders WHERE amount > 0 GROUP BY customer_id ORDER BY total DESC, customer_id LIMIT 2
