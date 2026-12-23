-- check: schema_placed_orders.toml => Proven
-- check: schema_placed_orders.toml with session = { time_zone = "America/New_York" } => Proven
-- @law unique(payment_id)
SELECT p.payment_id FROM payments p JOIN orders o ON o.order_id = p.order_id
WHERE p.paid_at - o.placed_at < INTERVAL '1 day'
