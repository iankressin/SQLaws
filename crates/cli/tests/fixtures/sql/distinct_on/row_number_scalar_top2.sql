-- check: distinct_on.toml => Proven
-- @law deterministic()
SELECT c.customer_id, (
  SELECT COUNT(*)
  FROM (
    SELECT order_id,
           row_number() OVER (PARTITION BY customer_id ORDER BY placed_at DESC, order_id) AS rn
    FROM orders
  ) AS latest
  WHERE rn <= 2
) AS buyers
FROM customers c
