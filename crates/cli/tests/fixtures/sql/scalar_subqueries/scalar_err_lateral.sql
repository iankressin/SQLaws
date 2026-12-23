-- @law unique(customer_id)
SELECT c.customer_id, d.n
FROM customers c
JOIN (SELECT (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id) AS n) d ON TRUE
