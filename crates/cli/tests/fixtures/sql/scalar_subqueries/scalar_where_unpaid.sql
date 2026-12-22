-- check: schema_scalar.toml => Violated
--   counterexample 0: len(/inputs/public.payments/rows) = 0
--   counterexample 0: /output/rows/0/cells/1/Int = 1
-- @law not_null(marker)
SELECT NULL AS marker, o.quantity FROM orders o
WHERE o.quantity > (SELECT COUNT(*) FROM payments p WHERE p.order_id = o.order_id)
  AND o.quantity = 1
