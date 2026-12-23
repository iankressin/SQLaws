-- @law returns(columns = 1)
SELECT customer_id
FROM orders
GROUP BY customer_id
HAVING quantity > 0
