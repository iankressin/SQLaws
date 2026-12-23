-- check: schema_set_operations.toml => Proven, Violated
-- @law same_as("set_intersect_first.sql")
-- @law same_as("set_union_first.sql")
SELECT order_id FROM payments
UNION
SELECT order_id FROM orders
INTERSECT
SELECT order_id FROM refunds
