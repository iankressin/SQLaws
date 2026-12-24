-- check: tied_orders.toml => Violated, Inconclusive
--   counterexample 0: len(/inputs/public.orders/rows) = 2
--   text: FAIL  unique(customer_id)  [counterexample found: 2 input rows]
-- @law unique(customer_id)
-- @law same_as("two_largest_orders.pgsql")
SELECT order_id, customer_id FROM orders ORDER BY amount DESC LIMIT 2
