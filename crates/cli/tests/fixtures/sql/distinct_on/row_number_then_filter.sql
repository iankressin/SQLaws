-- check: distinct_on.toml => Violated
-- @law same_as("row_number_filter_first.sql")
WITH ranked AS (
  SELECT order_id, quantity, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at, order_id) AS rn
  FROM orders
)
SELECT order_id FROM ranked WHERE quantity > 5 AND rn = 1
