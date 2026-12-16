-- check: schema.toml => Proven, Proven, Violated
-- @law preserves_count(orders, filtered = true)
-- @law preserves_sum(orders.amount -> amount, filtered = true)
-- @law preserves_count(orders)
SELECT o.amount FROM orders o
WHERE o.amount > 0 AND NOT EXISTS (SELECT * FROM payments p WHERE p.order_id <> p.order_id)
