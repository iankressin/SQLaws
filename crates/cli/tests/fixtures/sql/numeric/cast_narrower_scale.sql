-- check: schema_casts.toml => Violated
--   counterexample 0: len(/inputs/public.orders/rows) = 1
-- @law same_as("cast_wider_scale_ref.sql")
SELECT unit_price::int AS price FROM orders
