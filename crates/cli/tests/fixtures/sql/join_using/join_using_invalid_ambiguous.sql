-- @law not_null(order_id)
SELECT order_id
FROM orders o
INNER JOIN payments p1 ON o.order_id = p1.order_id
INNER JOIN payments p2 USING (order_id)
