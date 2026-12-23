-- check: schema_scalar.toml => Proven, Violated, Proven
--   counterexample 1: len(/inputs/public.payments/rows) = 0
--   counterexample 1: column(/output, n) = ["Null"]
-- @law preserves_count(orders, by = order_id)
-- @law not_null(n)
-- @law returns(columns = 2)
SELECT o.order_id, (SELECT SUM(p.amount) FROM payments p WHERE p.order_id = o.order_id) AS n
FROM orders o
