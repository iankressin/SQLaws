-- check: schema.toml => Proven, Proven, Violated
--   json: /files/0/results/0/label/text = "unique(order_id)"
--   json: /files/0/results/1/label/text = "not_null(order_id)"
--   json: /files/0/results/2/label/text = "preserves_sum(public.orders.amount -> total_amount)"
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, SUM(o.amount) AS total_amount
FROM orders o LEFT JOIN payments p ON o.order_id = p.order_id
GROUP BY o.order_id
