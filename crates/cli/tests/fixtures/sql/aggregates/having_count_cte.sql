-- check: having.toml => Proven
-- @law returns(columns = 1)
WITH t AS (SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id)
SELECT customer_id FROM t WHERE n > 1
