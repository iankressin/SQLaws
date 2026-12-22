-- check: schema_case.toml => Proven, Proven, Proven, Proven, Violated
--   counterexample 4: len(/inputs/public.orders/rows) = 2
--   counterexample 4: /output/rows/0 = /output/rows/1
-- @law returns(columns = 1)
-- @law returns(kind text)
-- @law not_null(kind)
-- @law preserves_count(orders)
-- @law unique(kind)
SELECT CASE WHEN quantity > 1 THEN 'bulk' ELSE 'single' END AS kind FROM orders
