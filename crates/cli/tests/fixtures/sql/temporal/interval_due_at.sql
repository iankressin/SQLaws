-- check: schema_placed_orders.toml => Proven, Proven, Proven, Violated
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven, Proven, Proven, Violated
-- @law unique(order_id)
-- @law not_null(due)
-- @law on_empty(no_rows)
-- @law unique(due)
SELECT order_id, placed_at + INTERVAL '1 hour' AS due FROM orders
