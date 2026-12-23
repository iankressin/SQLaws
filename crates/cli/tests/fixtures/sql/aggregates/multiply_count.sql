-- check: schema_order_lines.toml => Proven, Proven, Proven
-- @law returns(doubled bigint)
-- @law on_empty(zero)
-- @law not_null(doubled)
SELECT COUNT(*) * 2 AS doubled FROM order_lines
