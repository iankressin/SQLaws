-- check: schema_casts.toml => Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Violated
--   counterexample 1: column(/inputs/public.orders, quantity) = ["Null"]
--   counterexample 1: column(/output, q) = ["Null"]
-- @law returns(q numeric)
-- @law not_null(q)
SELECT (quantity + 1)::numeric AS q FROM orders
