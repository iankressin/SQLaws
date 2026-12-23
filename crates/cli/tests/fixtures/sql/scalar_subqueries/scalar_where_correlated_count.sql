-- check: schema_scalar.toml => Proven, Proven, Proven
-- @law unique(customer_id)
-- @law same_as("scalar_where_correlated_count_join.sql")
-- @law returns(columns = 1)
SELECT c.customer_id FROM customers c
WHERE (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id) < 3
