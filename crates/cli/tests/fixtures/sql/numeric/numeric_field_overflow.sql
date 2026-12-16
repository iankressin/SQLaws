-- @law unique(order_id)
SELECT order_id, amount
FROM orders
WHERE amount < '123.45'::numeric(4,2)
