-- @law preserves_sum(orders.amount -> total, by = customer_id, kept_groups = true)
WITH totals AS (SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY customer_id) SELECT customer_id, total FROM totals ORDER BY total DESC, customer_id LIMIT 2
