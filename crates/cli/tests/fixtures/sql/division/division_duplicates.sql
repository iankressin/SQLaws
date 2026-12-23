-- check: division.toml => Proven, Violated
-- @law preserves_count(orders)
-- @law unique(half)
SELECT order_id / 2 AS half FROM orders
