-- check: schema_scalar.toml => Proven, Proven
-- @law unique(order_id)
-- @law returns(columns = 1)
SELECT o.order_id FROM orders o
WHERE o.quantity > (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id)
