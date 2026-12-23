SELECT s.store_id, o.quantity, p.payment_id
FROM stores s JOIN orders o ON TRUE RIGHT JOIN payments p ON p.order_id = o.order_id
