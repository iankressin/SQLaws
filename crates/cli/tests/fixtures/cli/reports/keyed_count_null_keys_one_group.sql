-- check: keyed_counts.toml => Proven
-- @law preserves_count(orders, by = customer_id)
SELECT customer_id FROM orders
