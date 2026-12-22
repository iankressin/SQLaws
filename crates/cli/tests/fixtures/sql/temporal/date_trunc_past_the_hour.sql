-- check: schema_placed_orders.toml => Proven
-- @law unique(placed_at)
SELECT order_id, placed_at FROM orders
WHERE date_trunc('hour', placed_at) = placed_at
  AND placed_at >= TIMESTAMPTZ '2026-11-08 10:00:00.000001+00'
  AND placed_at < TIMESTAMPTZ '2026-11-08 11:00+00'
