-- check: having.toml => Proven, Proven
-- @law returns(columns = 1)
-- @law same_as("having_count_cte.sql")
SELECT customer_id FROM orders GROUP BY customer_id HAVING COUNT(*) > 1
