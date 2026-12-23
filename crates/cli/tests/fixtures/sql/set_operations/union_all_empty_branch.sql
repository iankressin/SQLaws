-- check: schema_set_operations.toml => Proven
-- @law same_as("payment_orders.sql")
SELECT order_id FROM refunds WHERE FALSE UNION ALL SELECT order_id FROM payments
