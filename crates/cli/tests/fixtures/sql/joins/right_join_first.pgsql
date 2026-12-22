SELECT s.store_id, o.quantity, p.payment_id
FROM payments p LEFT JOIN orders o ON p.order_id = o.order_id JOIN stores s ON TRUE
