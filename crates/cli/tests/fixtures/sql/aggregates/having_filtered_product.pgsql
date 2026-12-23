WITH costs AS (SELECT customer_id, quantity, quantity * unit_price AS cost FROM orders),
totals AS (SELECT customer_id, SUM(cost) AS total FROM costs GROUP BY customer_id),
large AS (SELECT customer_id, SUM(quantity) AS units FROM costs WHERE quantity > 1 GROUP BY customer_id)
SELECT t.customer_id, t.total FROM totals t JOIN large l ON l.customer_id = t.customer_id WHERE l.units > 2
