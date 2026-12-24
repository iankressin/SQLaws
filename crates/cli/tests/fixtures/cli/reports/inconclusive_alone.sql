-- check: tied_orders.toml => Inconclusive
--   line: INCONCLUSIVE  same_as("two_largest_orders.pgsql")
--   no text: PASS
-- check: tied_orders.toml tests/fixtures/repeated_customers.sql => Violated, Inconclusive
--   text: FAIL  unique(customer_id)  [counterexample found: 2 input rows]
--   text: ==> tests/fixtures/inconclusive_alone.sql (bound: 3)
-- @law same_as("two_largest_orders.pgsql")
SELECT order_id, customer_id FROM orders ORDER BY amount DESC LIMIT 2
