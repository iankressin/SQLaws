SELECT order_id, p.payment_id FROM orders o JOIN payments p USING (order_id)
