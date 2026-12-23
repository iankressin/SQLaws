-- check: having.toml => Proven
-- @law returns(columns = 2)
WITH t AS (SELECT customer_id, SUM(quantity) AS units FROM orders GROUP BY customer_id)
SELECT customer_id, units FROM t WHERE units > 0
