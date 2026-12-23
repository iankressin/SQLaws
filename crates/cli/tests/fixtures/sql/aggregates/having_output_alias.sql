-- @law returns(columns = 2)
SELECT customer_id, SUM(quantity) AS units
FROM orders
GROUP BY customer_id
HAVING units > 0
