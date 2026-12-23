-- check: schema_casts.toml => Proven, Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Violated, Violated, Violated
--   counterexample 1: column(/inputs/public.orders, unit_price) = ["Null"]
--   counterexample 1: column(/output, i) = ["Null"]
--   counterexample 2: column(/output, b) = ["Null"]
--   counterexample 3: column(/output, s) = ["Null"]
-- @law returns(i integer, b bigint, s smallint)
-- @law not_null(i)
-- @law not_null(b)
-- @law not_null(s)
SELECT unit_price::int AS i, (unit_price + quantity)::bigint AS b, CAST(unit_price AS smallint) AS s
FROM orders
