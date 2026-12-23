-- check: schema_order_lines.toml => Violated
--   counterexample 0: column(/inputs/public.order_lines, weight) = [{"Numeric": "Infinity"}]
--   counterexample 0: column(/output, reversed) = [{"Numeric": "-Infinity"}]
-- @law finite(reversed)
SELECT weight * -2 AS reversed FROM order_lines WHERE weight = 'Infinity'::numeric
