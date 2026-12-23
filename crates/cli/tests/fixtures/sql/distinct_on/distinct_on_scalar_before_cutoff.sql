-- check: distinct_on.toml => Proven
-- @law deterministic()
SELECT DISTINCT ON (customer_id) customer_id, order_id,
       (SELECT COUNT(*) FROM payments p WHERE p.order_id = orders.order_id) AS payments
FROM orders
WHERE order_id > (SELECT MIN(order_id) FROM payments)
ORDER BY customer_id, placed_at DESC, order_id
