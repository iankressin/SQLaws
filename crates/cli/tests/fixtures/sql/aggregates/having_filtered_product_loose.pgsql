SELECT o.customer_id, SUM(o.quantity * o.unit_price) AS total
FROM orders o
GROUP BY o.customer_id
HAVING o.customer_id IS NOT NULL AND SUM(o.quantity) FILTER (WHERE o.quantity >= 1) > 2
