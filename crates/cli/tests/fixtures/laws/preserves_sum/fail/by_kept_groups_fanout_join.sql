-- @law preserves_sum(orders.amount -> total, by = customer_id, kept_groups = true)
SELECT o.customer_id, SUM(o.amount) AS total FROM orders o JOIN payments p ON p.order_id = o.order_id GROUP BY o.customer_id ORDER BY total DESC, o.customer_id LIMIT 2
