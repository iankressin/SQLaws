-- check: schema_scalar.toml => Proven, Violated, Proven
--   counterexample 1: len(/inputs/public.orders/rows) = 0
--   counterexample 1: column(/output, n) = ["Null"]
-- @law preserves_count(customers, by = customer_id)
-- @law not_null(n)
-- @law returns(columns = 2)
SELECT c.customer_id,
  (SELECT MAX(o.quantity) FROM orders o WHERE o.customer_id = c.customer_id) AS n
FROM customers c
