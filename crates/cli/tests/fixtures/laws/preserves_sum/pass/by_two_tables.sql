-- @law preserves_sum(store_orders.amount + web_orders.amount -> total, by = customer_id)
WITH store AS (
  SELECT customer_id, SUM(amount) AS amount FROM store_orders GROUP BY customer_id
), web AS (
  SELECT customer_id, SUM(amount) AS amount FROM web_orders GROUP BY customer_id
)
SELECT c.customer_id, COALESCE(s.amount, 0) + COALESCE(w.amount, 0) AS total
FROM customers c
LEFT JOIN store s ON s.customer_id = c.customer_id
LEFT JOIN web w ON w.customer_id = c.customer_id
