-- check: schema_order_lines.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
-- @law not_null(returned)
SELECT returned, (weight * weight)::numeric(3,0) AS area FROM order_lines
WHERE weight > 100 AND weight < 1000
