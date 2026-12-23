-- check: schema_numeric.toml => Violated, Proven
--   counterexample 0: column(/output, price) = [{"Numeric": "NaN"}]
-- @law not_null(marker)
-- @law not_null(price)
SELECT NULL::int AS marker, list_price::numeric(10,2) AS price
FROM orders WHERE list_price = 'NaN'::numeric
