-- @law returns(columns = 2)
SELECT order_id, placed_at FROM orders
EXCEPT
SELECT order_id, amount FROM payments
