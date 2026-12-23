-- check: schema_casts.toml => Proven
-- check: schema_casts_nullable.toml => Proven
-- @law not_null(wrong)
SELECT NULL::int AS wrong FROM orders
WHERE (unit_price = 2.5 AND unit_price::int <> 3)
   OR (unit_price = -2.5 AND unit_price::int <> -3)
   OR (unit_price = 2.4 AND unit_price::int <> 2)
   OR (unit_price = 1.05 AND unit_price::numeric(10,1) <> 1.1)
   OR (unit_price = -1.05 AND unit_price::numeric(10,1) <> -1.1)
   OR (unit_price = 1250 AND unit_price::numeric(10,-2) <> 1300)
