-- check: distinct_on.toml => Proven
-- @law same_as("distinct_on_latest.sql")
SELECT customer_id, order_id
FROM (
  SELECT customer_id, order_id,
         row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
  FROM orders
)
WHERE rn = 1
