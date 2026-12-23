-- @law returns(columns = 2)
SELECT order_id, rank() OVER (ORDER BY quantity DESC) AS r FROM orders
