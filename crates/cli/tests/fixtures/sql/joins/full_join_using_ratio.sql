-- check: joins.toml => Violated
-- @law safe_division()
SELECT COUNT(order_id) FILTER (WHERE order_id > 0) / COUNT(*) AS positive_share
FROM orders FULL JOIN payments USING (order_id)
