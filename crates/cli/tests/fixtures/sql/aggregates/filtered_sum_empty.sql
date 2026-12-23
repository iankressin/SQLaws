-- check: nullable_orders.toml => Proven
-- @law on_empty(null)
SELECT SUM(quantity) FILTER (WHERE quantity > 1) AS total FROM orders
