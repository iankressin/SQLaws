-- check: schema_scalar.toml => Proven, Proven
-- @law unique(customer_id)
-- @law returns(columns = 1)
SELECT c.customer_id FROM customers c WHERE (SELECT COUNT(*) FROM orders) < 3
