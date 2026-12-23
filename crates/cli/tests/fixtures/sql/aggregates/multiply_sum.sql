-- check: schema_order_lines.toml => Proven, Proven, Violated
-- @law returns(columns = 1)
-- @law on_empty(null)
-- @law not_null(doubled)
SELECT SUM(quantity) * 2 AS doubled FROM order_lines
