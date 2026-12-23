-- check: derived_tables.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 2
--   counterexample 0: /inputs/public.orders/rows/0/cells/2 = /inputs/public.orders/rows/1/cells/2
-- @law deterministic()
SELECT id FROM (SELECT order_id FROM orders ORDER BY quantity LIMIT 1) AS t (id)
