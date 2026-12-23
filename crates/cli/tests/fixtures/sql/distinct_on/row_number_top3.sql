-- @law deterministic()
WITH ranked AS (
  SELECT order_id, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at, order_id) AS rn FROM orders
)
SELECT order_id FROM ranked WHERE rn <= 3
