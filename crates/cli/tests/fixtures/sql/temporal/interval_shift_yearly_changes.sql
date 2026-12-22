-- @law returns(columns = 2)
SELECT order_id, placed_at + INTERVAL '1 day' AS due FROM orders
