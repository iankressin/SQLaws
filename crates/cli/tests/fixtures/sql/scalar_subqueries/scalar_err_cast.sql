-- @law unique(customer_id)
SELECT c.customer_id, (SELECT SUM(amount) FROM payments)::int AS total FROM customers c
