-- @law returns(columns = 2)
WITH r AS (SELECT order_id, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at) AS rn FROM orders)
SELECT order_id, rn FROM r WHERE rn = 1
