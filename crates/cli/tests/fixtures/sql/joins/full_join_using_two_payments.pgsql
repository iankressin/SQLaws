WITH numbered AS (
  SELECT order_id, payment_id,
         row_number() OVER (PARTITION BY order_id ORDER BY payment_id) AS rn
  FROM orders FULL JOIN payments USING (order_id)
)
SELECT order_id, payment_id FROM numbered WHERE rn <= 2
