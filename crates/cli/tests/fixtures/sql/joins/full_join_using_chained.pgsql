SELECT COALESCE(COALESCE(o.order_id, p.order_id), s.store_id) AS order_id, p.payment_id
FROM orders o FULL JOIN payments p ON o.order_id = p.order_id
FULL JOIN stores s ON COALESCE(o.order_id, p.order_id) = s.store_id
