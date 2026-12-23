-- check: schema_casts.toml => Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Violated, Proven
--   counterexample 1: len(/inputs/public.orders/rows) = 2
--   counterexample 1: /output/rows/0 = /output/rows/1
-- @law returns(columns = 1)
-- @law unique(order_id)
-- @law same_as("cast_comparison_ref.sql")
SELECT order_id FROM orders WHERE quantity::numeric > unit_price
