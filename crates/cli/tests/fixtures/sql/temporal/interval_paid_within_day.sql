-- check: schema_placed_orders.toml => Proven, Proven, Violated
-- @law unique(payment_id)
-- @law same_as("interval_paid_within_day_ref.sql")
-- @law preserves_count(payments)
SELECT p.payment_id FROM payments p JOIN orders o ON o.order_id = p.order_id
WHERE p.paid_at < o.placed_at + INTERVAL '1 day'
