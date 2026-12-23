-- check: distinct_on.toml => Proven
-- @law unique(order_id)
WITH ranked AS (
  SELECT order_id, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at, order_id) AS rn
  FROM orders WHERE quantity > 5
)
SELECT order_id FROM ranked WHERE rn = 1
