-- check: schema_placed_orders.toml => Proven, Proven
-- @law returns(columns = 2)
-- @law same_as("interval_recent_orders_ref.sql")
SELECT order_id, placed_at FROM orders
WHERE placed_at >= TIMESTAMPTZ '2026-11-08 00:00+00' - '7 days'::interval
  AND placed_at - '1 hour'::interval < TIMESTAMPTZ '2026-11-08 00:00+00'
