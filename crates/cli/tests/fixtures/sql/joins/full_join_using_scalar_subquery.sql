-- check: joins.toml => Proven, Violated
-- @law same_as("full_join_using_scalar_subquery.pgsql")
-- @law same_as("full_join_using_scalar_subquery_left_key.pgsql")
SELECT order_id, (SELECT COUNT(*) FROM stores s WHERE s.store_id = j.order_id) AS n
FROM orders FULL JOIN payments USING (order_id) AS j
WHERE order_id > (SELECT MIN(store_id) FROM stores)
