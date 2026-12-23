-- @law unique(customer_id)
SELECT c.customer_id, (SELECT COUNT(*) FROM orders o WHERE o.customer_id < c.customer_id) AS n
FROM customers c
