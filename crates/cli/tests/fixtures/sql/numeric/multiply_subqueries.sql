-- check: schema_order_lines.toml --bound 2 => Proven, Violated
--   counterexample 1: len(/inputs/public.order_lines/rows) = 2
-- @law same_as("multiply_subqueries_ref.sql")
-- @law same_as("multiply_subqueries_reversed.sql")
SELECT DISTINCT ON (doubled) doubled, returned
FROM (SELECT returned, SUM(quantity) * 2 AS doubled FROM order_lines
      GROUP BY returned HAVING SUM(quantity) * 2 > 10) AS s
WHERE doubled >= (SELECT MIN(quantity) * 2 FROM order_lines)
ORDER BY doubled, returned
