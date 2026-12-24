-- check: schema_numeric.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
-- @law not_null(marker)
SELECT NULL::int AS marker, list_price::numeric(10,2) AS price
FROM orders WHERE list_price = 'Infinity'::numeric OR list_price = '-Infinity'::numeric
