-- check: division.toml => Proven, Violated
-- @law unique(order_id)
-- @law preserves_count(orders)
SELECT order_id FROM orders
WHERE unit_price / 3 + unit_price / 3 + unit_price / 3 = unit_price
