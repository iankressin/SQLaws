-- check: schema_order_lines.toml => Proven, Proven, Proven, Violated, Violated
-- @law returns(doubled int)
-- @law not_null(doubled)
-- @law on_empty(no_rows)
-- @law preserves_sum(order_lines.quantity -> doubled)
-- @law unique(doubled)
SELECT quantity * 2 AS doubled FROM order_lines
