-- @law returns(columns = 1)
SELECT order_id FROM orders
UNION ALL
SELECT order_id, amount FROM payments
