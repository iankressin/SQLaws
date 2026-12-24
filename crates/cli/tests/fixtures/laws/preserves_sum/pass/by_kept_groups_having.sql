-- @law preserves_sum(orders.amount -> total, by = customer_id, kept_groups = true)
SELECT customer_id, SUM(amount) AS total FROM orders GROUP BY customer_id HAVING SUM(amount) > 10
