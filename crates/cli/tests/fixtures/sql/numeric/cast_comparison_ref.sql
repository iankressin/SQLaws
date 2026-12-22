-- check: schema_casts.toml => Proven
-- @law unique(order_id)
SELECT order_id FROM orders WHERE quantity > unit_price
