-- check: schema_set_operations.toml => Violated
--   counterexample 0: len(/output/rows) = 2
--   counterexample 0: len(/inputs/public.payments/rows) = 2
-- @law unique(order_id)
SELECT order_id FROM payments UNION ALL SELECT order_id FROM payments WHERE FALSE
