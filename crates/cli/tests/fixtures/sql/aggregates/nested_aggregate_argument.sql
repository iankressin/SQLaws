-- @law not_null(total)
SELECT customer_id, SUM(COALESCE(COUNT(*), 0)) AS total FROM orders GROUP BY customer_id
