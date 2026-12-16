-- check: schema_numeric.toml => Proven, Proven
-- @law preserves_sum(orders.amount -> amount)
-- @law preserves_sum(orders.order_id -> order_id_as_numeric)
SELECT o.amount, o.order_id + 0.00 AS order_id_as_numeric FROM orders o
WHERE (o.amount <> 1.0 OR o.amount = 1.00)
  AND (o.quantity >= o.order_id OR o.quantity < o.order_id)
