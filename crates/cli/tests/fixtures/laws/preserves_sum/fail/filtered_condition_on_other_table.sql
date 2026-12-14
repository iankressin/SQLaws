-- @law preserves_sum(orders.amount -> amount, filtered = true)
SELECT o.order_id, o.amount FROM orders o LEFT JOIN customers c ON o.customer_id = c.customer_id WHERE c.customer_id IS NOT NULL
