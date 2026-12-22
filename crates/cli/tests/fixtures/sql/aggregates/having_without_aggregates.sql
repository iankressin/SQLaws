-- check: having.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 0
--   counterexample 0: len(/output/rows) = 1
-- @law on_empty(no_rows)
SELECT 1 AS one FROM orders HAVING TRUE
