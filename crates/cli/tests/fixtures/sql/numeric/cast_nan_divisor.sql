-- check: schema_casts.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
-- @law safe_division()
SELECT quantity / unit_price::int AS rate FROM orders WHERE unit_price >= 0.5
