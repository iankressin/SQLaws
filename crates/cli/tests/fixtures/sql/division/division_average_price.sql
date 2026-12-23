-- check: division.toml => Proven, Proven, Proven, Proven
-- @law safe_division()
-- @law returns(customer_id integer, avg_price numeric, n bigint)
-- @law unique(customer_id)
-- @law preserves_count(orders -> n)
SELECT customer_id, SUM(unit_price) / NULLIF(SUM(quantity), 0) AS avg_price, COUNT(*) AS n
FROM orders GROUP BY customer_id
