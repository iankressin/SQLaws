-- check: schema_set_operations.toml => Violated
--   counterexample 0: len(/output/rows) = 2
--   counterexample 0: len(/inputs/public.orders/rows) = 1
--   counterexample 0: len(/inputs/public.payments/rows) = 1
-- @law unique(order_id)
SELECT order_id FROM orders UNION ALL SELECT order_id FROM payments
