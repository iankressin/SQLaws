-- check: schema_placed_orders.toml => Proven
-- @law unique(order_id)
SELECT order_id, placed_at FROM orders
WHERE placed_at >= TIMESTAMPTZ '2026-01-01 00:00+00' AND placed_at < TIMESTAMPTZ '2027-01-01 00:00+00'
