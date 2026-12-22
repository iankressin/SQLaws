-- check: schema_set_operations.toml => Proven, Proven
-- @law same_as("distinct_known_refund_orders.sql")
-- @law not_null(order_id)
SELECT order_id FROM refunds EXCEPT SELECT order_id FROM refunds WHERE order_id IS NULL
