-- check: division.toml => Proven, Proven, Proven
-- @law safe_division()
-- @law not_null(avg_price)
-- @law unique(customer_id)
SELECT customer_id, COALESCE(SUM(unit_price) / NULLIF(SUM(quantity), 0), 0) AS avg_price
FROM orders GROUP BY customer_id
