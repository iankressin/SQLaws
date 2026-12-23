-- check: schema_scalar.toml => Proven, Violated, Proven
-- @law preserves_count(orders -> n, by = customer_id, filtered = true)
-- @law preserves_count(orders -> n, by = customer_id)
-- @law unique(customer_id)
SELECT o.customer_id, COUNT(*) AS n, (SELECT COUNT(*) FROM payments) AS paid
FROM orders o WHERE o.quantity > 0 GROUP BY o.customer_id
