-- check: division.toml => Proven, Proven, Violated
-- @law safe_division()
-- @law unique(order_id)
-- @law preserves_count(orders)
SELECT order_id FROM orders WHERE unit_price / NULLIF(quantity, 0) > 10
