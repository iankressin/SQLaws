-- @law returns(columns = 2)
SELECT c.customer_id,
  (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id HAVING COUNT(*) > 1) AS n
FROM customers c
