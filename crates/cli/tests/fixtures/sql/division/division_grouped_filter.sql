-- @law safe_division()
WITH totals AS (SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id)
SELECT customer_id FROM totals WHERE 12 / n > 1
