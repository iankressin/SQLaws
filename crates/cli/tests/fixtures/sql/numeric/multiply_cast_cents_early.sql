-- check: schema_order_lines.toml => Proven
-- @law returns(columns = 2)
SELECT (quantity * unit_price::numeric(10,1))::numeric(10,2) AS line_total,
  (quantity * unit_price)::int AS whole
FROM order_lines
