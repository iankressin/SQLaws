-- check: schema.toml => Proven, Proven, Violated
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, SUM(o.amount) AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
GROUP BY o.order_id
