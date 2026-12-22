-- check: schema_set_operations.toml => Proven, Proven, Proven, Proven
-- @law returns(columns = 1)
-- @law returns(amount numeric)
-- @law not_null(amount)
-- @law on_empty(no_rows)
SELECT amount FROM payments UNION ALL SELECT unit_price FROM orders
