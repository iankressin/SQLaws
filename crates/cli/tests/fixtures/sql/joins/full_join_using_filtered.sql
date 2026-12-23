-- check: joins.toml --bound 2 => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 0
-- @law same_as("full_join_using_filtered.pgsql")
-- @law same_as("full_join_using_filtered_left_key.pgsql")
SELECT order_id, COUNT(*) FILTER (WHERE payment_id IS NULL) AS unpaid,
  SUM(quantity * payment_id) AS total, MAX(order_id + payment_id) AS high
FROM orders FULL JOIN payments USING (order_id)
GROUP BY order_id
