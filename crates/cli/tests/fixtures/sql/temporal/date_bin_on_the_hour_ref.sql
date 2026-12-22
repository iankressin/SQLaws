-- check: schema_placed_orders.toml => Proven
-- @law unique(order_id)
SELECT order_id, placed_at FROM orders
WHERE date_bin('1 hour', placed_at, TIMESTAMPTZ '2026-01-01 00:00+00') = placed_at
  AND placed_at >= TIMESTAMPTZ '2026-11-08 10:00+00' AND placed_at < TIMESTAMPTZ '2026-11-08 11:00+00'
