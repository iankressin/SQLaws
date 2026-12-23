-- check: schema_set_operations.toml => Violated
--   counterexample 0: column(/output, order_id) = ["Null", "Null"]
-- @law unique(order_id)
SELECT order_id FROM refunds WHERE order_id IS NULL
UNION ALL
SELECT order_id FROM refunds WHERE order_id IS NULL
