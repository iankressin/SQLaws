-- @law returns(columns = 1)
WITH u AS (SELECT order_id FROM orders EXCEPT ALL SELECT order_id FROM payments)
SELECT order_id FROM u
