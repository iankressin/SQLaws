-- check: schema_set_operations.toml => Proven, Violated
--   counterexample 1: column(/output, order_id) = ["Null"]
-- @law same_as("distinct_refund_orders.sql")
-- @law not_null(order_id)
SELECT order_id FROM refunds INTERSECT SELECT order_id FROM refunds
