-- check: schema_set_operations.toml => Proven
-- @law unique(order_id)
WITH known AS (SELECT order_id FROM payments UNION SELECT order_id FROM orders)
SELECT order_id FROM known INTERSECT SELECT order_id FROM refunds
