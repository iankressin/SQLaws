SELECT o.order_id, p.payment_id FROM payments p FULL JOIN orders o ON p.order_id = o.order_id
