-- check: schema_numeric.toml => Proven, Proven
-- @law not_null(price)
-- @law unique(order_id)
SELECT order_id, list_price::int AS price FROM orders
WHERE list_price > '-Infinity'::numeric AND list_price < 'Infinity'::numeric
