-- check: schema_scalar.toml => Proven
-- @law same_as("scalar_correlated_count_join.sql")
SELECT c.customer_id,
       (SELECT COUNT(*) FROM (SELECT customer_id FROM orders) t WHERE t.customer_id = c.customer_id) AS n
FROM customers c
