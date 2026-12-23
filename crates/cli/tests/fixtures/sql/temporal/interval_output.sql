-- @law returns(columns = 2)
SELECT order_id, INTERVAL '1 day' AS grace FROM orders
