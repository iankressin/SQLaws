-- check: having.toml => Proven, Proven, Proven
-- @law returns(columns = 2)
-- @law same_as("having_sum_cte.sql")
-- @law unique(customer_id)
SELECT customer_id, SUM(quantity) AS units FROM orders GROUP BY customer_id HAVING SUM(quantity) > 0
