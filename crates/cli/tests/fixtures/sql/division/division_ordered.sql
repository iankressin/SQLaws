-- check: division.toml => Proven, Proven
-- @law safe_division()
-- @law unique(customer_id)
SELECT customer_id, SUM(unit_price) / NULLIF(SUM(quantity), 0) AS avg_price
FROM orders GROUP BY customer_id ORDER BY customer_id
