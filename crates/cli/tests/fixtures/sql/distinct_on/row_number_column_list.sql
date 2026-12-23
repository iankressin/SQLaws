-- @law deterministic()
WITH ranked (c, o, n) AS (
  SELECT customer_id, order_id,
         row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
  FROM orders
)
SELECT c, o FROM ranked WHERE n = 1
