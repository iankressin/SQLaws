-- @law unique(customer_id)
SELECT c.customer_id, (SELECT quantity FROM orders) AS n FROM customers c
