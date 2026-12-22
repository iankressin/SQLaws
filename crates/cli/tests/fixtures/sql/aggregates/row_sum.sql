-- check: nullable_orders.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 2
-- @law same_as("column_sums.sql")
SELECT SUM(quantity + returned) AS moved FROM orders
