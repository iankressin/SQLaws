-- @law not_null(order_id)
SELECT order_id
FROM orders o
INNER JOIN payments p USING (order_id, order_id)
