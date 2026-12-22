-- check: schema_casts.toml => Violated
--   text: division by zero
-- @law safe_division()
SELECT quantity / unit_price::int AS rate FROM orders WHERE unit_price = 0.4
