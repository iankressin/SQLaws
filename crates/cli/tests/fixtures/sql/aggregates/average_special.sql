-- check: schema_numeric.toml => Violated, Proven
--   counterexample 0: /output/rows/0/cells/1/Numeric = "NaN"
-- @law not_null(marker)
-- @law not_null(mean_amount)
WITH priced AS (SELECT order_id, amount AS price FROM orders),
means AS (
  SELECT order_id, AVG(price) AS mean_amount
  FROM priced WHERE price = 'NaN'::numeric
  GROUP BY order_id
  ORDER BY AVG(price) LIMIT 1
)
SELECT NULL AS marker, mean_amount FROM means WHERE mean_amount = 'NaN'::numeric
