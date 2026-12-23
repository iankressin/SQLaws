-- check: schema_scalar.toml => Proven, Violated, Proven
--   counterexample 1: len(/inputs/public.orders/rows) = 0
--   counterexample 1: len(/output/rows) = 1
--   counterexample 1: column(/output, first_order) = ["Null"]
-- @law on_empty(null)
-- @law not_null(first_order)
-- @law returns(columns = 1)
SELECT (SELECT order_id FROM orders ORDER BY order_id LIMIT 1) AS first_order
