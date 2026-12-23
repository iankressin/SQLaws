-- check: joins.toml => Proven, Violated
-- @law same_as("right_join_scalar_subquery.pgsql")
-- @law same_as("right_join_scalar_subquery_inner.pgsql")
SELECT p.payment_id, (SELECT COUNT(*) FROM stores s WHERE s.store_id = o.quantity) AS n
FROM orders o RIGHT JOIN payments p ON o.order_id = p.order_id
