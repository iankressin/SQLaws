-- check: schema_casts.toml => Proven, Proven, Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Violated, Violated, Violated, Violated
--   counterexample 1: column(/output, n) = ["Null"]
--   counterexample 2: column(/output, i) = ["Null"]
--   counterexample 3: column(/output, b) = ["Null"]
--   counterexample 4: column(/output, p) = ["Null"]
-- @law returns(n numeric, i integer, b bigint, p numeric)
-- @law not_null(n)
-- @law not_null(i)
-- @law not_null(b)
-- @law not_null(p)
SELECT quantity::numeric AS n, quantity::int AS i, quantity::bigint AS b, unit_price::numeric AS p
FROM orders
