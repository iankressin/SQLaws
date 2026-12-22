-- check: schema_scalar.toml => Violated
--   json: len(/files/0/results/0/outcome/Violated/division/inputs/public.orders/rows) = 1
--   json: len(/files/0/results/0/outcome/Violated/division/inputs/public.payments/rows) = 0
-- @law safe_division()
SELECT o.quantity / (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id) AS share FROM orders o
