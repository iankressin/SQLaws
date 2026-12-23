-- @law safe_division()
-- @law not_null(share)
SELECT customer_id, AVG(unit_price) / 2 AS share FROM orders GROUP BY customer_id
