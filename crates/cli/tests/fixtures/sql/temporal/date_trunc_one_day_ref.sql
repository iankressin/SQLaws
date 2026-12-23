-- check: schema_placed_orders.toml => Proven
-- @law returns(columns = 2)
SELECT order_id, placed_at FROM orders
WHERE placed_at >= TIMESTAMPTZ '2026-11-08 00:00+00'
  AND placed_at < TIMESTAMPTZ '2026-11-09 00:00+00'
