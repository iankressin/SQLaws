-- @law unique(customer_id)
SELECT c.customer_id, (SELECT COUNT(*) AS a, SUM(quantity) AS b FROM orders) AS n FROM customers c
