-- check: schema_scalar.toml => Proven, Proven
-- @law same_as("scalar_correlated_count_join.sql")
-- @law not_null(n)
SELECT d.customer_id, d.n
FROM (
  SELECT c.customer_id, (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id)
  FROM customers c
) d (customer_id, n)
