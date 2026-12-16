-- check: schema.toml => Proven, Violated
-- @law unique(order_id)
-- @law preserves_sum(orders.amount -> amount)
WITH paid AS (SELECT DISTINCT order_id FROM payments)
SELECT o.order_id, o.amount FROM orders o
INNER JOIN paid ON o.order_id = paid.order_id
