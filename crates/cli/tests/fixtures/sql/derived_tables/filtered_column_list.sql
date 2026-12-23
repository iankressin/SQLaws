-- check: derived_tables.toml => Proven, Violated
-- @law preserves_count(orders, by = (order_id -> id), filtered = true)
-- @law preserves_count(orders, by = (order_id -> id))
SELECT o.id FROM orders AS o (id, cust, qty) WHERE o.qty > 1
