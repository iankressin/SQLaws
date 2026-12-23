WITH joined AS (
  SELECT COALESCE(o.order_id, p.order_id) AS order_id, o.quantity, p.payment_id
  FROM orders o FULL JOIN payments p ON o.order_id = p.order_id
)
SELECT order_id, COUNT(*) FILTER (WHERE payment_id IS NULL) AS unpaid,
  SUM(quantity * payment_id) AS total, MAX(order_id + payment_id) AS high
FROM joined
GROUP BY order_id
