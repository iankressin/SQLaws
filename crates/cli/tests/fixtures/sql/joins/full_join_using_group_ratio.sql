-- check: joins.toml => Proven
-- @law safe_division()
SELECT order_id, COUNT(order_id) FILTER (WHERE order_id > 0) / COUNT(*) AS positive_share
FROM orders FULL JOIN payments USING (order_id)
GROUP BY order_id
