-- @law preserves_sum(orders.amount -> total, by = customer_id, kept_groups = true)
SELECT o.customer_id, SUM(o.amount) AS total FROM orders o WHERE EXISTS (SELECT 1 FROM payments p WHERE p.order_id = o.order_id) GROUP BY o.customer_id
