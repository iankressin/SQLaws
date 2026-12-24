-- check: tied_orders.toml => Violated, Inconclusive
--   counterexample 0: len(/inputs/public.orders/rows) = 0
--   counterexample 0: column(/output, customer_id) = ["Null"]
-- @law on_empty(zero)
-- @law same_as("largest_order_customer.pgsql")
SELECT MAX(customer_id) AS customer_id
FROM (SELECT customer_id FROM orders ORDER BY amount DESC LIMIT 1) AS largest
