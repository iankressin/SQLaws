-- check: schema_set_operations.toml => Violated
--   counterexample 0: column(/output, order_id) = ["Null"]
-- @law not_null(order_id)
SELECT order_id FROM payments UNION ALL SELECT order_id FROM refunds
