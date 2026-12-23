-- check: schema_order_lines.toml => Proven
-- @law returns(columns = 2)
SELECT (unit_price * quantity)::numeric(10,2) AS line_total, (unit_price * quantity)::int AS whole
FROM order_lines
