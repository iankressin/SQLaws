-- check: schema_order_lines.toml => Violated
--   counterexample 0: column(/output, returned) = ["Null"]
-- @law not_null(returned)
SELECT returned, (weight * weight)::numeric(3,0) AS area FROM order_lines
WHERE weight > 1 AND weight < 2
