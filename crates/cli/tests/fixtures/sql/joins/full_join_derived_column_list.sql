-- check: joins.toml => Proven, Violated
--   counterexample 1: len(/inputs/public.orders/rows) = 0
-- @law same_as("full_join_using.pgsql")
-- @law same_as("full_join_using_left_key.pgsql")
SELECT *
FROM orders FULL JOIN (SELECT order_id AS id, payment_id FROM payments) p (order_id) USING (order_id)
