-- check: nullable_orders.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 2
-- @law same_as("row_sum.sql")
SELECT SUM(quantity) + SUM(returned) AS moved FROM orders
