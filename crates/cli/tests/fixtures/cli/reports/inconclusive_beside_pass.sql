-- check: tied_orders.toml => Proven, Inconclusive
--   line: PASS  returns(columns = 2)  [output schema]
--   line: INCONCLUSIVE  same_as("two_largest_orders.pgsql")
-- @law returns(columns = 2)
-- @law same_as("two_largest_orders.pgsql")
SELECT order_id, customer_id FROM orders ORDER BY amount DESC LIMIT 2
