-- check: schema_placed_orders.toml => Proven, Proven, Proven, Violated
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven, Violated, Proven, Proven
-- @law returns(columns = 2)
-- @law same_as("date_trunc_one_day_ref.sql")
-- @law on_empty(no_rows)
-- @law unique(placed_at)
SELECT order_id, placed_at FROM orders
WHERE date_trunc('day', placed_at) = TIMESTAMPTZ '2026-11-08 00:00+00'
