-- @law unique(order_id)
SELECT order_id, amount
FROM orders
WHERE 1.5::bool
