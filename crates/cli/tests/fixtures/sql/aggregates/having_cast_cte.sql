-- check: having.toml => Proven
-- @law returns(columns = 1)
WITH t AS (SELECT customer_id, SUM(unit_price) AS s, AVG(quantity) AS a FROM orders GROUP BY customer_id)
SELECT customer_id FROM t WHERE s::int > 2 AND a::int >= 2
