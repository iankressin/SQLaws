-- check: schema_casts.toml => Proven, Proven
-- check: schema_casts_nullable.toml => Violated, Proven
--   counterexample 0: len(/inputs/public.orders/rows) = 2
--   counterexample 0: /output/rows/0 = /output/rows/1
-- @law unique(id)
-- @law preserves_count(orders)
SELECT order_id::numeric AS id FROM orders
