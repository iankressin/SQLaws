-- check: schema_numeric.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
--   text: Filter out the rows that raise the error or add a `finite` axiom
-- @law not_null(marker)
SELECT NULL::int AS marker, list_price::int AS price
FROM orders WHERE list_price = 'NaN'::numeric
