-- @law returns(columns = 1)
SELECT o.order_id
FROM orders o, (SELECT p.payment_id FROM payments p WHERE p.order_id = o.order_id) d
