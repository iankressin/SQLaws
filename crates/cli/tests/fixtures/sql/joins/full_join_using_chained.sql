-- check: joins.toml --bound 2 => Proven, Violated
--   counterexample 1: column(/output, payment_id) = ["Null", "Null"]
-- @law same_as("full_join_using_chained.pgsql")
-- @law not_null(payment_id)
WITH s AS (SELECT store_id AS order_id FROM stores)
SELECT order_id, payment_id
FROM orders FULL JOIN payments USING (order_id) FULL JOIN s USING (order_id)
