-- check: schema_case.toml => Proven, Proven, Violated
--   counterexample 2: column(/output, value) = ["Null"]
-- @law returns(value numeric)
-- @law preserves_count(orders)
-- @law not_null(value)
SELECT CASE WHEN quantity > 1 THEN quantity WHEN quantity = 1 THEN unit_price END AS value FROM orders
