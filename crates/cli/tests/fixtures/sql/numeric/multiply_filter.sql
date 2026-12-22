-- check: schema_order_lines.toml => Proven, Proven
-- @law returns(columns = 1)
-- @law unique(line_id)
SELECT line_id FROM order_lines WHERE quantity * 2 > 10
