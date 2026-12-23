-- check: nullable_orders.toml => Proven
-- @law unique(customer_id)
WITH everyone AS (SELECT customer_id, SUM(quantity) AS every FROM orders GROUP BY customer_id),
large AS (
  SELECT customer_id, SUM(quantity) AS total, MIN(quantity) AS low, MAX(quantity) AS high,
    COUNT(DISTINCT quantity) AS kinds
  FROM orders WHERE quantity > 1 GROUP BY customer_id
),
small AS (SELECT customer_id, SUM(returned) AS returned FROM orders WHERE quantity <= 1 GROUP BY customer_id)
SELECT e.customer_id, l.total, l.low, l.high, COALESCE(l.kinds, 0) AS kinds, s.returned, e.every
FROM everyone e
LEFT JOIN large l ON l.customer_id = e.customer_id OR (l.customer_id IS NULL AND e.customer_id IS NULL)
LEFT JOIN small s ON s.customer_id = e.customer_id OR (s.customer_id IS NULL AND e.customer_id IS NULL)
