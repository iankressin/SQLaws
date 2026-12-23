WITH positive AS (
  SELECT customer_id, quantity, SUM(quantity * unit_price) AS spent
  FROM orders WHERE unit_price > 0 GROUP BY customer_id, quantity
)
SELECT DISTINCT ON (customer_id) customer_id, quantity, spent FROM positive ORDER BY customer_id, quantity DESC
