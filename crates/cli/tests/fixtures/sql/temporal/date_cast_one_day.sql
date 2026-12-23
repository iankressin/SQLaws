-- check: schema_placed_orders.toml => Proven, Proven
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven, Violated
-- @law returns(columns = 2)
-- @law same_as("date_trunc_one_day_ref.sql")
SELECT order_id, placed_at FROM orders WHERE placed_at::date = DATE '2026-11-08'
