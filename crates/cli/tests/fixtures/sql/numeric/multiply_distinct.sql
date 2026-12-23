-- check: schema_order_lines.toml => Proven
-- @law unique(doubled)
SELECT DISTINCT quantity * 2 AS doubled FROM order_lines
