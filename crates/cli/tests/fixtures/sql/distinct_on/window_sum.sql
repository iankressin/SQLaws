-- @law returns(columns = 2)
SELECT order_id, SUM(quantity) OVER (PARTITION BY customer_id) AS units FROM orders
