-- check: schema_case.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 1
--   counterexample 1: column(/output, kind) = ["Null"]
-- @law preserves_count(orders)
-- @law not_null(kind)
SELECT CASE WHEN quantity > 1 THEN 'bulk' END AS kind FROM orders
