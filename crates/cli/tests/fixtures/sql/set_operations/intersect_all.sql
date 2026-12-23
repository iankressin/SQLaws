-- @law returns(columns = 1)
SELECT order_id FROM orders INTERSECT ALL SELECT order_id FROM payments
