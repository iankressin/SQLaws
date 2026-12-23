-- check: distinct_on.toml => Proven
-- @law deterministic()
WITH ranked AS (
  SELECT customer_id, quantity, COUNT(*) AS n,
         row_number() OVER (PARTITION BY customer_id ORDER BY quantity) AS rn
  FROM orders
  GROUP BY customer_id, quantity
  HAVING COUNT(*) > 1
)
SELECT customer_id, quantity, n FROM ranked WHERE rn = 1
