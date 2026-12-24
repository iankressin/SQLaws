SELECT MAX(customer_id) AS customer_id
FROM (SELECT customer_id FROM orders ORDER BY amount DESC, order_id LIMIT 1) AS largest
