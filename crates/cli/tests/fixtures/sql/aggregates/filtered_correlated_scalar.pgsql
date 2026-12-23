SELECT c.customer_id,
  (SELECT COUNT(*) FROM orders o WHERE o.customer_id = c.customer_id AND o.quantity > 1) AS large,
  (SELECT SUM(o.quantity) FROM orders o WHERE o.customer_id = c.customer_id) * 2 AS doubled
FROM customers c
