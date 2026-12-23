SELECT p.payment_id, (SELECT COUNT(*) FROM stores s WHERE s.store_id = o.quantity) AS n
FROM payments p LEFT JOIN orders o ON o.order_id = p.order_id
