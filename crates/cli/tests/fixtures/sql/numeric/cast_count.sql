-- check: schema_casts.toml => Proven, Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Proven, Proven, Proven
-- @law returns(columns = 1)
-- @law returns(n numeric)
-- @law not_null(n)
-- @law on_empty(zero)
SELECT COUNT(*)::numeric AS n FROM orders
