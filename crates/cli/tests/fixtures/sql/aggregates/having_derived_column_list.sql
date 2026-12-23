-- check: having.toml => Proven, Proven
-- @law returns(columns = 1)
-- @law same_as("having_count_cte.sql")
SELECT d.c AS customer_id
FROM (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id HAVING COUNT(*) > 1) AS d (c, n)
