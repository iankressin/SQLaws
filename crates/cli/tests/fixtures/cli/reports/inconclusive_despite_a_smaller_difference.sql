-- check: tied_orders.toml => Inconclusive
--   no text: PASS
-- @law same_as("no_orders.pgsql")
SELECT order_id, customer_id FROM orders ORDER BY amount DESC LIMIT 2
