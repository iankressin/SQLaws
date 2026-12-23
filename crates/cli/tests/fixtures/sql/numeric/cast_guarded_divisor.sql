-- check: schema_casts.toml => Proven
-- check: schema_casts_nullable.toml => Proven
-- @law safe_division()
SELECT quantity / NULLIF(unit_price::int, 0) AS rate, unit_price::int / unit_price::int AS one
FROM orders WHERE unit_price >= 0.5 AND unit_price < 'Infinity'::numeric
