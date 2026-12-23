-- check: schema_scalar.toml => Proven, Proven, Violated
--   counterexample 2: len(/inputs/public.payments/rows) = 0
--   counterexample 2: column(/output, paid) = ["Null"]
-- @law preserves_count(orders, by = order_id)
-- @law not_null(paid_count)
-- @law not_null(paid)
SELECT o.order_id,
       (SELECT SUM(p.amount)::int FROM payments p WHERE p.order_id = o.order_id) AS paid,
       (SELECT COUNT(*)::numeric FROM payments p WHERE p.order_id = o.order_id) AS paid_count
FROM orders o
