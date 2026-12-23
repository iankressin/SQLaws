-- check: schema_set_operations.toml => Proven, Proven
-- @law returns(quantity numeric)
-- @law unique(quantity)
SELECT quantity FROM orders UNION SELECT unit_price FROM orders
