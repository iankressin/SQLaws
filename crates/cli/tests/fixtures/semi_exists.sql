-- check: schema.toml => Proven, Violated, Violated
-- @law unique(order_id)
-- @law preserves_count(orders)
-- @law not_null(marker)
SELECT o.order_id, NULL AS marker
FROM orders o WHERE EXISTS (SELECT 1 FROM payments p WHERE p.order_id = o.order_id)
