SELECT o.order_id, o.quantity, p.payment_id
FROM orders o FULL JOIN payments p ON o.order_id = p.order_id
