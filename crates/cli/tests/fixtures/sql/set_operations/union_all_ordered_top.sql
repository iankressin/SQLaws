-- check: schema_set_operations.toml => Proven, Proven
-- @law deterministic()
-- @law unique(kind, id)
SELECT 'payment' AS kind, payment_id AS id, amount FROM payments
UNION ALL
SELECT 'order' AS kind, order_id, unit_price FROM orders
ORDER BY 1, id
LIMIT 2
