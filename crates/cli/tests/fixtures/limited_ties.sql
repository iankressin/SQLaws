-- check: schema.toml => Violated
-- @law not_null(marker)
WITH a AS (SELECT order_id FROM orders ORDER BY amount LIMIT 1),
     b AS (SELECT order_id FROM orders ORDER BY amount LIMIT 1)
SELECT NULL AS marker FROM a JOIN b ON a.order_id <> b.order_id
