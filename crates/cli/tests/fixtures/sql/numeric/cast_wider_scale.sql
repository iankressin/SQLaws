-- check: schema_casts.toml => Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Proven
-- @law returns(price numeric(12, 3))
-- @law same_as("cast_wider_scale_ref.sql")
SELECT unit_price::numeric(12,3) AS price FROM orders
