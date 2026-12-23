-- check: schema_set_operations.toml => Proven, Proven, Proven, Proven
-- @law returns(columns = 1)
-- @law unique(order_id)
-- @law not_null(order_id)
-- @law on_empty(no_rows)
SELECT order_id FROM orders UNION SELECT order_id FROM payments
