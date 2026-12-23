-- check: having.toml => Proven, Proven
-- @law returns(columns = 1)
-- @law same_as("having_count_cte.sql")
WITH t (c, n) AS (SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id HAVING COUNT(*) > 1)
SELECT c AS customer_id FROM t
