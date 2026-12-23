-- check: schema_scalar.toml => Proven, Proven
-- @law preserves_count(orders, by = order_id, filtered = true)
-- @law returns(columns = 2)
SELECT o.order_id, (SELECT COUNT(*) FROM payments) AS paid FROM orders o WHERE o.quantity > 0
