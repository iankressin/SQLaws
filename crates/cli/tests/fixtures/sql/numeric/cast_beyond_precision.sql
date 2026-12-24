-- check: schema_numeric.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
-- @law not_null(marker)
SELECT NULL::int AS marker, amount::numeric(3,1) AS price FROM orders WHERE amount = 99.95
