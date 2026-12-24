-- check: schema_numeric.toml => Inconclusive
--   text: a rounding cast raises an error on every database found
-- @law preserves_count(orders, filtered = true)
SELECT order_id, list_price::int AS price FROM orders
WHERE (order_id = 1 AND list_price = 1) OR (order_id = 2 AND list_price = 'NaN'::numeric)
ORDER BY order_id LIMIT 1
