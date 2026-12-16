-- check: schema.toml => Proven, Proven, Proven, Violated
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law not_null(merged_id)
-- @law not_null(right_key)
SELECT j.*, j.order_id AS merged_id, o.amount, p.order_id AS right_key
FROM orders o
LEFT JOIN payments p USING (order_id) AS j
WHERE p.order_id IS NULL
