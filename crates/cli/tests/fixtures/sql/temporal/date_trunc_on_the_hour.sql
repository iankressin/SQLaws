-- check: schema_placed_orders.toml => Proven, Proven, Violated
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven, Proven, Violated
--   counterexample 2: column(/output, placed_at) = [{"TimestampTz": "2026-11-08 10:00:00+00"}, {"TimestampTz": "2026-11-08 10:00:00+00"}]
-- @law same_as("extract_on_the_hour_ref.sql")
-- @law same_as("date_bin_on_the_hour_ref.sql")
-- @law unique(placed_at)
SELECT order_id, placed_at FROM orders
WHERE date_trunc('hour', placed_at) = placed_at
  AND placed_at >= TIMESTAMPTZ '2026-11-08 10:00+00' AND placed_at < TIMESTAMPTZ '2026-11-08 11:00+00'
