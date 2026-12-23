-- check: schema_casts.toml => Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Proven, Proven
-- @law returns(total integer)
-- @law not_null(total)
-- @law on_empty(zero)
SELECT COALESCE(SUM(unit_price), 0)::int AS total FROM orders
