-- check: schema_casts.toml => Violated
-- @law preserves_sum(orders.unit_price -> total)
SELECT SUM(unit_price)::int AS total FROM orders
