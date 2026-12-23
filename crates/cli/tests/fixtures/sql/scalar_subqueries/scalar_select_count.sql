-- check: schema_scalar.toml => Proven, Proven, Proven
-- @law preserves_count(customers, by = customer_id)
-- @law not_null(n)
-- @law returns(columns = 2)
SELECT c.customer_id, (SELECT COUNT(*) FROM orders) AS n FROM customers c
