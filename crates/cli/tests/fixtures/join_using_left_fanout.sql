-- check: schema.toml => Violated, Violated, Violated
--   text: FAIL  unique(order_id)
--   text: FAIL  preserves_sum(public.orders.amount -> amount)
--   text: FAIL  unique(order_id, payment_id)
--   text: Input table: public.orders
--   text: Input table: public.payments
--   text: Query output
-- @law unique(order_id)
-- @law preserves_sum(orders.amount -> amount)
-- @law unique(order_id, payment_id)
SELECT *
FROM orders o
LEFT JOIN payments p USING (order_id)
