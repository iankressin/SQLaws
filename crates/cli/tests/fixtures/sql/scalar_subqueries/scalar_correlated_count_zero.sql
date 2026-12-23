-- check: schema_scalar.toml => Violated
--   counterexample 0: len(/inputs/public.customers/rows) = 1
--   counterexample 0: len(/inputs/public.orders/rows) = 0
--   counterexample 0: /output/rows/0/cells/1/Int = 0
-- @law not_null(marker)
SELECT NULL AS marker,
  (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id) AS n
FROM customers c
WHERE c.customer_id NOT IN (SELECT customer_id FROM orders)
