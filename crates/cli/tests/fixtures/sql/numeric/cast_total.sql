-- check: schema_casts.toml => Proven, Proven, Proven
-- check: schema_casts_nullable.toml => Proven, Proven, Proven
-- @law returns(total numeric(12, 2))
-- @law preserves_sum(orders.unit_price -> total)
-- @law on_empty(null)
SELECT SUM(unit_price)::numeric(12,2) AS total FROM orders
