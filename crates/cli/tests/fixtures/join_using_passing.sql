-- check: schema.toml => Proven, Proven
--   text: PASS  unique(order_id)  [proven up to 3 rows/table]
--   text: PASS  not_null(order_id)  [proven up to 3 rows/table]
-- @law unique(order_id)
-- @law not_null(order_id)
SELECT order_id, SUM(o.amount) AS total_amount
FROM orders o
LEFT JOIN payments p USING (order_id)
GROUP BY order_id
