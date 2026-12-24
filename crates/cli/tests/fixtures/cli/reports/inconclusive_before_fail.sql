-- check: tied_orders.toml => Inconclusive, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 3
--   text: FAIL  deterministic()  [counterexample found: 3 input rows]
--   line: INCONCLUSIVE  same_as("two_largest_orders.pgsql")
--   no text: PASS
-- @law same_as("two_largest_orders.pgsql")
-- @law deterministic()
SELECT order_id, customer_id FROM orders ORDER BY amount DESC LIMIT 2
