-- @law deterministic()
WITH ranked AS (
  SELECT customer_id, order_id,
         row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
  FROM orders
)
SELECT c.customer_id,
       (SELECT COUNT(*) FROM ranked WHERE ranked.customer_id = c.customer_id AND rn = 1) AS n
FROM customers c
