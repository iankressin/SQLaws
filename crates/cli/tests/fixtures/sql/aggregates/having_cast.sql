-- check: having.toml => Proven
-- @law same_as("having_cast_cte.sql")
SELECT customer_id FROM orders
GROUP BY customer_id HAVING SUM(unit_price)::int > 2 AND AVG(quantity)::int >= 2
