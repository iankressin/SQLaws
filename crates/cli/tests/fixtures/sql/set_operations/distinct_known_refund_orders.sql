-- check: schema_set_operations.toml => Proven
-- @law not_null(order_id)
SELECT DISTINCT order_id FROM refunds WHERE order_id IS NOT NULL
