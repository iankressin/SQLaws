-- check: schema_placed_orders.toml => Proven
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven
-- @law same_as("date_trunc_one_day_ref.sql")
SELECT order_id, placed_at FROM orders
WHERE date_trunc('day', placed_at, 'UTC') = TIMESTAMPTZ '2026-11-08 00:00+00'
