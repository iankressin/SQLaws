-- check: schema.toml => Proven, Proven, Violated
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law not_null(right_key)
SELECT order_id, o.amount, p.order_id AS right_key
FROM orders o
LEFT JOIN payments p USING (order_id)
WHERE p.order_id IS NULL
