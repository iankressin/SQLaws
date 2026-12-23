-- check: schema_set_operations.toml => Proven
-- @law unique(order_id)
SELECT DISTINCT order_id FROM refunds
