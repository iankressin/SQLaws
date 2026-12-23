-- check: schema_set_operations.toml => Proven
-- @law unique(order_id)
WITH refunded AS (SELECT order_id FROM orders INTERSECT SELECT order_id FROM refunds)
SELECT order_id FROM payments UNION SELECT order_id FROM refunded
