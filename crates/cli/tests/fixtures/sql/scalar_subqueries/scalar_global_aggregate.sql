-- check: schema_scalar.toml => Proven, Proven, Violated
--   counterexample 2: len(/inputs/public.orders/rows) = 0
--   counterexample 2: len(/output/rows) = 1
-- @law preserves_count(orders -> n)
-- @law not_null(paid)
-- @law not_null(total)
SELECT COUNT(*) AS n, SUM(quantity) AS total, (SELECT COUNT(*) FROM payments) AS paid FROM orders
