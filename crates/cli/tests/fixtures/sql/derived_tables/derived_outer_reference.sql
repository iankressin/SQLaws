-- @law unique(customer_id)
SELECT c.customer_id, t.n
FROM customers c
JOIN (SELECT COUNT(*) AS n FROM orders o WHERE o.customer_id = c.customer_id) t ON TRUE
