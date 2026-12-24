-- check: tied_orders.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 1
-- @law same_as("no_orders.pgsql")
SELECT order_id, customer_id FROM orders ORDER BY amount DESC, order_id LIMIT 2
