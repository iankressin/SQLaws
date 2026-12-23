SELECT p.order_id, o.quantity, p.payment_id
FROM payments p LEFT JOIN orders o ON o.order_id = p.order_id
