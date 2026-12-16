-- check: schema_numeric.toml => Violated
--   text: FAIL  preserves_sum(public.orders.amount -> total_amount)
--   text: Input table: public.orders
--   text: Input table: public.payments
--   snapshot: numeric_violated_text
--   json snapshot: numeric_violated_json
-- @law preserves_sum(orders.amount -> total_amount)
SELECT o.order_id, o.amount AS total_amount
FROM orders o
LEFT JOIN payments p ON o.order_id = p.order_id
