-- check: schema_set_operations.toml => Proven, Violated
--   counterexample 1: column(/output, order_id) = ["Null"]
-- @law unique(order_id)
-- @law not_null(order_id)
SELECT order_id FROM refunds WHERE order_id IS NULL
UNION
SELECT order_id FROM refunds WHERE order_id IS NULL
