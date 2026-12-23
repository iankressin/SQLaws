-- check: schema_placed_orders.toml => Proven, Proven, Proven, Proven, Violated
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven, Proven, Proven, Violated, Violated
--   counterexample 3: column(/inputs/public.orders, placed_at) = [{"TimestampTz": "2026-10-31 23:00:00+00"}]
-- @law returns(columns = 2)
-- @law unique(order_id)
-- @law on_empty(no_rows)
-- @law same_as("interval_recent_orders_ref.sql")
-- @law unique(placed_at)
SELECT order_id, placed_at FROM orders
WHERE placed_at >= TIMESTAMPTZ '2026-11-08 00:00+00' - INTERVAL '7 days'
  AND placed_at < make_interval(hours => 1) + TIMESTAMPTZ '2026-11-08 00:00+00'
