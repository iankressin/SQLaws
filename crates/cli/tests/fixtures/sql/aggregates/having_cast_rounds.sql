-- check: having.toml => Violated
-- @law same_as("having_cast_cte.sql")
SELECT customer_id FROM orders
GROUP BY customer_id HAVING SUM(unit_price) > 2 AND AVG(quantity) >= 2
