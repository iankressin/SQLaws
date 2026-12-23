-- check: schema_scalar.toml => Proven, Proven, Proven, Proven, Proven
-- @law preserves_count(customers, by = customer_id)
-- @law preserves_count(orders -> n, by = customer_id)
-- @law not_null(n)
-- @law same_as("scalar_correlated_count_join.sql")
-- @law returns(columns = 2)
SELECT c.customer_id, (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id) AS n
FROM customers c
