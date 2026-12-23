-- check: distinct_on.toml => Proven, Violated
-- @law same_as("row_number_having.sql")
-- @law same_as("distinct_on_having_late.sql")
SELECT DISTINCT ON (customer_id) customer_id, quantity, COUNT(*) AS n
FROM orders
GROUP BY customer_id, quantity
HAVING COUNT(*) > 1
ORDER BY customer_id, quantity
