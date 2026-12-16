-- check: schema.toml => Violated, Violated, Proven
--   counterexample 0: len(/inputs/public.orders/rows) = 0
--   counterexample 0: len(/output/rows) = 1
-- @law not_null(lowest)
-- @law not_null(highest)
-- @law not_null(n)
SELECT MIN(amount) AS lowest, MAX(amount) AS highest, COUNT(*) AS n
FROM orders WHERE amount <> amount
