-- check: schema_order_lines.toml --bound 3 => Proven, Proven, Violated, Proven, Violated
-- @law returns(columns = 1)
-- @law returns(line_total numeric)
-- @law returns(line_total numeric(10,2))
-- @law not_null(line_total)
-- @law finite(line_total)
SELECT quantity * unit_price AS line_total FROM order_lines
