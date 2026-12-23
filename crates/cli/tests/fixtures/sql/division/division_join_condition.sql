-- @law unique(order_id)
SELECT o.order_id FROM orders o JOIN customers c ON o.order_id / 2 = c.customer_id
