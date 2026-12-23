-- check: schema_casts.toml => Proven, Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Violated, Violated, Violated
--   counterexample 1: column(/output, price) = ["Null"]
--   counterexample 2: column(/inputs/public.orders, quantity) = ["Null"]
--   counterexample 2: column(/output, units) = ["Null"]
--   counterexample 3: column(/output, total) = ["Null"]
-- @law returns(price numeric(10, 1), units numeric(12, 2), total numeric(12, 1))
-- @law not_null(price)
-- @law not_null(units)
-- @law not_null(total)
SELECT unit_price::numeric(10,1) AS price, quantity::numeric(12,2) AS units,
  (unit_price + quantity)::numeric(12,1) AS total
FROM orders
