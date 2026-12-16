-- @law unique(order_id)
SELECT order_id, amount
FROM orders
WHERE amount > 'abc'::numeric
