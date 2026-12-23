-- check: schema_order_lines.toml => Proven, Proven, Violated, Violated
--   counterexample 2: len(/inputs/public.order_lines/rows) = 1
--   counterexample 3: len(/inputs/public.order_lines/rows) = 1
-- @law returns(line_total numeric(10, 2), whole int)
-- @law same_as("multiply_cast_ref.sql")
-- @law same_as("multiply_cast_whole_early.sql")
-- @law same_as("multiply_cast_cents_early.sql")
SELECT (quantity * unit_price)::numeric(10,2) AS line_total, (quantity * unit_price)::int AS whole
FROM order_lines
