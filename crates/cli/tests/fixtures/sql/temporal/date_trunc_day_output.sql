-- check: schema_placed_orders.toml => Proven, Proven, Proven, Violated
-- check: schema_placed_orders.toml with session = { time_zone = "America/Sao_Paulo" } => Proven, Proven, Proven, Violated
-- @law unique(order_id)
-- @law not_null(day)
-- @law on_empty(no_rows)
-- @law unique(day)
SELECT order_id, date_trunc('day', placed_at) AS day FROM orders
