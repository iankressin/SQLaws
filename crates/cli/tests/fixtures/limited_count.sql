-- check: schema.toml => Violated, Violated, Proven
-- @law preserves_count(orders, filtered = true)
-- @law preserves_sum(orders.amount -> amount, filtered = true)
-- @law unique(amount)
SELECT amount FROM orders WHERE amount > 0 ORDER BY order_id DESC LIMIT 1
