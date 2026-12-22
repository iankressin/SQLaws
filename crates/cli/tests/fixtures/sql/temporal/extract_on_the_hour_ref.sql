-- check: schema_placed_orders.toml => Proven
-- @law unique(order_id)
SELECT order_id, placed_at FROM orders
WHERE EXTRACT(minute FROM placed_at) = 0 AND EXTRACT(second FROM placed_at) = 0
  AND placed_at >= TIMESTAMPTZ '2026-11-08 10:00+00' AND placed_at < TIMESTAMPTZ '2026-11-08 11:00+00'
