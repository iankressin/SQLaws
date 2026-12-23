-- check: division.toml => Proven, Proven, Proven
-- @law returns(columns = 2)
-- @law unique(order_id)
-- @law preserves_count(orders)
SELECT order_id, unit_price / quantity AS unit_share FROM orders
