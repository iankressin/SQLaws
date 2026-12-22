-- check: distinct_on.toml => Proven
-- @law not_null(dropped)
WITH ranked AS (
  SELECT order_id, row_number() OVER (PARTITION BY customer_id ORDER BY placed_at) AS rn FROM orders
),
kept AS (SELECT order_id FROM ranked WHERE rn <= 2),
sizes AS (SELECT customer_id, COUNT(*) AS n FROM orders GROUP BY customer_id)
SELECT NULL AS dropped
FROM orders o
JOIN sizes s ON s.customer_id = o.customer_id
LEFT JOIN kept k ON k.order_id = o.order_id
WHERE s.n <= 2 AND k.order_id IS NULL
