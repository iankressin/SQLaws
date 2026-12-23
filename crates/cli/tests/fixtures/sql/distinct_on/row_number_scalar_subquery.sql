-- check: distinct_on.toml => Proven, Violated
-- @law same_as("row_number_scalar_reference.sql")
-- @law same_as("row_number_scalar_top2.sql")
SELECT c.customer_id, (
  SELECT COUNT(*)
  FROM (
    SELECT order_id,
           row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
    FROM orders
  ) AS latest
  WHERE rn = 1
) AS buyers
FROM customers c
