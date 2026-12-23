SELECT order_id, COUNT(*) FILTER (WHERE payment_id IS NULL) AS unpaid,
  SUM(quantity * payment_id) AS total, MAX(orders.order_id + payment_id) AS high
FROM orders FULL JOIN payments USING (order_id)
GROUP BY order_id
